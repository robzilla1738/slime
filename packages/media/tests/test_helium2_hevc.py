"""Verification suite for HEVC multi-tile, dependent slice segments, LTR and Main12."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_avc_matrices import pack
from test_h264 import decode, ffmpeg
from test_hevc import compare
from test_hevc_inter import stream

# H.265 Tables 9-52 / 9-53 state transition and LPS range tables.
LPS = [
    128, 176, 208, 240, 128, 167, 197, 227, 128, 158, 187, 216,
    123, 150, 178, 205, 116, 142, 169, 195, 111, 135, 160, 185,
    105, 128, 152, 175, 100, 122, 144, 166,  95, 116, 137, 158,
     90, 110, 130, 150,  85, 104, 123, 142,  81,  99, 117, 135,
     77,  94, 111, 128,  73,  89, 105, 122,  69,  85, 100, 116,
     66,  80,  95, 110,  62,  76,  90, 104,  59,  72,  86,  99,
     56,  69,  81,  94,  53,  65,  77,  89,  51,  62,  73,  85,
     48,  59,  69,  80,  46,  56,  66,  76,  43,  53,  63,  72,
     41,  50,  59,  69,  39,  48,  56,  65,  37,  45,  54,  62,
     35,  43,  51,  59,  33,  41,  48,  56,  32,  39,  46,  53,
     30,  37,  43,  50,  29,  35,  41,  48,  27,  33,  39,  45,
     26,  31,  37,  43,  24,  30,  35,  41,  23,  28,  33,  39,
     22,  27,  32,  37,  21,  26,  30,  35,  20,  24,  29,  33,
     19,  23,  27,  31,  18,  22,  26,  30,  17,  21,  25,  28,
     16,  20,  23,  27,  15,  19,  22,  25,  14,  18,  21,  24,
     14,  17,  20,  23,  13,  16,  19,  22,  12,  15,  18,  21,
     12,  14,  17,  20,  11,  14,  16,  19,  11,  13,  15,  18,
     10,  12,  15,  17,  10,  12,  14,  16,   9,  11,  13,  15,
      9,  11,  12,  14,   8,  10,  12,  14,   8,   9,  11,  13,
      7,   9,  11,  12,   7,   9,  10,  12,   7,   8,  10,  11,
      6,   8,   9,  11,   6,   7,   9,  10,   6,   7,   8,   9,
      2,   2,   2,   2,
]

NEXT_LPS = [
     0,  0,  1,  2,  2,  4,  4,  5,  6,  7,  8,  9,
     9, 11, 11, 12, 13, 13, 15, 15, 16, 16, 18, 18,
    19, 19, 21, 21, 22, 22, 23, 24, 24, 25, 26, 26,
    27, 27, 28, 29, 29, 30, 30, 30, 31, 32, 32, 33,
    33, 33, 34, 34, 35, 35, 35, 36, 36, 36, 37, 37,
    37, 38, 38, 63,
]

NEXT_MPS = [
     1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12,
    13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
    25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36,
    37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48,
    49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60,
    61, 62, 62, 63,
]

# Context initValue rows for initType 0 (I) and initType 1 (P), plus REF_IDX/DIRECTION.
INIT_I = [
    153, 200, 139, 141, 157, 154, 154, 154, 154, 154, 184, 154,
    154, 154, 184,  63, 154, 154, 154, 154, 153, 138, 138, 111,
    141,  94, 138, 182, 154, 154, 154, 154, 154, 154, 139, 139,
    110, 110, 124, 125, 140, 153, 125, 127, 140, 109, 111, 143,
    127, 111,  79, 108, 123,  63, 110, 110, 124, 125, 140, 153,
    125, 127, 140, 109, 111, 143, 127, 111,  79, 108, 123,  63,
     91, 171, 134, 141, 111, 111, 125, 110, 110,  94, 124, 108,
    124, 107, 125, 141, 179, 153, 125, 107, 125, 141, 179, 153,
    125, 107, 125, 141, 179, 153, 125, 140, 139, 182, 182, 152,
    136, 152, 136, 153, 136, 139, 111, 136, 139, 111, 140,  92,
    137, 138, 140, 152, 138, 139, 153,  74, 149,  92, 139, 107,
    122, 152, 140, 179, 166, 182, 140, 227, 122, 197, 138, 153,
    136, 167, 152, 152,
]

INIT_P = [
    153, 185, 107, 139, 126, 154, 197, 185, 201, 149, 154, 139,
    154, 154, 154, 152,  79, 110, 122, 168, 124, 138,  94, 153,
    111, 149, 107, 167, 154, 154, 140, 198, 154, 154, 139, 139,
    125, 110,  94, 110,  95,  79, 125, 111, 110,  78, 110, 111,
    111,  95,  94, 108, 123, 108, 125, 110,  94, 110,  95,  79,
    125, 111, 110,  78, 110, 111, 111,  95,  94, 108, 123, 108,
    121, 140,  61, 154, 155, 154, 139, 153, 139, 123, 123,  63,
    153, 166, 183, 140, 136, 153, 154, 166, 183, 140, 136, 153,
    154, 166, 183, 140, 136, 153, 154, 170, 153, 123, 123, 107,
    121, 107, 121, 167, 151, 183, 140, 151, 183, 140, 154, 196,
    196, 167, 154, 152, 167, 182, 182, 134, 149, 136, 153, 121,
    136, 137, 169, 194, 166, 167, 154, 167, 137, 182, 107, 167,
     91, 122, 107, 167,
]

INTER_TAIL = [153, 153, 95, 79, 63, 31, 31]

SAO_MERGE = 0
SAO_TYPE = 1
SPLIT_CU = 2
CU_SKIP = 6
PRED_MODE = 9
PART = 10
PREV = 14
CHROMA = 15
MERGE = 17
MERGE_IDX = 18
CBF_Y = 23
CBF_C = 25
DELTA_QP = 32
LAST_X = 36
LAST_Y = 54
SIG = 76
GT1 = 118
GT2 = 142


def ue(v):
    bits = f"{v + 1:b}"
    return "0" * (len(bits) - 1) + bits


def se(v):
    return ue(2 * abs(v) - (1 if v > 0 else 0))


def nal(nal_type, bitstr):
    # Append RBSP trailing bits only if caller hasn't already byte-aligned.
    hdr = f"0{nal_type:06b}000000001"
    return b"\x00\x00\x00\x01" + pack(hdr + bitstr)


def rbsp_finish(bitstr):
    return bitstr + "1" + "0" * (-(len(bitstr) + 1) % 8)


def init_states(qp, init_type):
    row = INIT_I if init_type == 0 else INIT_P
    vals = row + INTER_TAIL
    out = []
    q = max(0, qp)
    for v in vals:
        m = (v >> 4) * 5 - 45
        n = (v & 15) * 8 - 16
        raw = ((m * q) >> 4) + n
        pre = max(1, min(126, raw))
        out.append(2 * (63 - pre) if pre < 64 else 2 * (pre - 64) + 1)
    return out


class CabacEnc:
    """Minimal H.265 CABAC arithmetic encoder verified against FFmpeg."""

    def __init__(self, states=None):
        self.states = list(states) if states is not None else []
        self.low = 0
        self.rng = 510
        self.first = True
        self.outstanding = 0
        self.bits = []

    def reset_arith(self):
        self.low = 0
        self.rng = 510
        self.first = True
        self.outstanding = 0
        self.bits = []

    def put_bit(self, b):
        if self.first:
            self.first = False
        else:
            self.bits.append(b)
        while self.outstanding > 0:
            self.bits.append(1 - b)
            self.outstanding -= 1

    def renorm(self):
        while self.rng < 256:
            if self.low < 256:
                self.put_bit(0)
            elif self.low >= 512:
                self.low -= 512
                self.put_bit(1)
            else:
                self.low -= 256
                self.outstanding += 1
            self.rng <<= 1
            self.low <<= 1

    def bin(self, ctx, val):
        cur = self.states[ctx]
        st = cur >> 1
        mps = cur & 1
        lps = LPS[st * 4 + ((self.rng >> 6) & 3)]
        self.rng -= lps
        if val != mps:
            self.low += self.rng
            self.rng = lps
            flip = 1 if st == 0 else 0
            self.states[ctx] = (NEXT_LPS[st] << 1) | (mps ^ flip)
        else:
            self.states[ctx] = (NEXT_MPS[st] << 1) | mps
        self.renorm()

    def bypass(self, val):
        self.low <<= 1
        if val:
            self.low += self.rng
        if self.low >= 1024:
            self.put_bit(1)
            self.low -= 1024
        elif self.low < 512:
            self.put_bit(0)
        else:
            self.low -= 512
            self.outstanding += 1

    def raw(self, val, count):
        for shift in range(count - 1, -1, -1):
            self.bypass((val >> shift) & 1)

    def terminate(self, val):
        self.rng -= 2
        if val:
            self.low += self.rng
            self.rng = 2
            self.renorm()
            self.put_bit((self.low >> 9) & 1)
            self.bits.append((self.low >> 8) & 1)
            self.bits.append(1)
            while len(self.bits) % 8 != 0:
                self.bits.append(0)
        else:
            self.renorm()

    def to_bitstr(self):
        return "".join(str(b) for b in self.bits)


def esc_len(bitstr):
    assert len(bitstr) % 8 == 0
    raw = int(bitstr, 2).to_bytes(len(bitstr) // 8, "big")
    out = bytearray()
    for byte in raw:
        if byte <= 3 and out.endswith(b"\x00\x00"):
            out.append(3)
        out.append(byte)
    return len(out)


def encode_ptl(profile_idc=1, level_idc=120):
    compat = "".join("1" if i == profile_idc else "0" for i in range(32))
    return (f"000{profile_idc:05b}" + compat +
            "1000" + "0" * 44 + f"{level_idc:08b}")


def make_vps():
    b = ("0000" + "11" + "000000" + "000" + "1" + "1" * 16 +
         encode_ptl() + "0" + ue(3) + ue(0) + ue(0) + "000000" + ue(0) + "00")
    return nal(32, rbsp_finish(b))


def make_sps(w, h, ctu=32, min_cu=8, sao=False, amp=False, temporal=False,
             poc_bits=4, lt_sps=(), bit_depth=8, st_sets=()):
    assert ctu in (16, 32, 64) and min_cu in (8, 16)
    min_cu_log = min_cu.bit_length() - 1
    ctu_log = ctu.bit_length() - 1
    extra = bit_depth - 8
    profile = 4 if bit_depth == 12 else (2 if bit_depth == 10 else 1)
    b = ("0000" + "000" + "1" + encode_ptl(profile) + ue(0) + ue(1) +
         ue(w) + ue(h) + "0" + ue(extra) + ue(extra) + ue(poc_bits - 4) +
         "0" + ue(3) + ue(0) + ue(0) +
         ue(min_cu_log - 3) + ue(ctu_log - min_cu_log) +
         ue(0) + ue(min(5, ctu_log) - 2) +
         ue(0) + ue(0) +
         "0" + ("1" if amp else "0") + ("1" if sao else "0") + "0" +
         ue(len(st_sets)))
    for neg, pos in st_sets:
        b += ue(len(neg)) + ue(len(pos))
        prev = 0
        for d in neg:
            b += ue(abs(d - prev) - 1) + "1"
            prev = d
        prev = 0
        for d in pos:
            b += ue(abs(d - prev) - 1) + "1"
            prev = d
    if lt_sps:
        b += "1" + ue(len(lt_sps))
        for poc_lsb, used in lt_sps:
            b += f"{poc_lsb:0{poc_bits}b}" + ("1" if used else "0")
    else:
        b += "0"
    b += ("1" if temporal else "0") + "0" + "0" + "0"
    return nal(33, rbsp_finish(b))


def make_pps(dependent=False, init_qp=26, delta_qp=False, tiles=None,
             wpp=False, across_slices=False, deblock=True,
             loop_across_tiles=True, uniform=True, col_w=None, row_h=None,
             sao_flag=False, modify=False):
    b = (ue(0) + ue(0) +
         ("1" if dependent else "0") +
         "0" + "000" + "0" + "0" +
         ue(0) + ue(0) +
         se(init_qp - 26) +
         "0" + "0" +
         ("1" + ue(0) if delta_qp else "0") +
         se(0) + se(0) + "0" + "0" + "0" + "0")
    if tiles is not None:
        nc, nr = tiles
        b += "1" + ("1" if wpp else "0") + ue(nc - 1) + ue(nr - 1)
        if uniform:
            b += "1"
        else:
            b += "0"
            for cw in col_w[:-1]:
                b += ue(cw - 1)
            for rh in row_h[:-1]:
                b += ue(rh - 1)
        b += "1" if loop_across_tiles else "0"
    else:
        b += "0" + ("1" if wpp else "0")
    b += "1" if across_slices else "0"
    if not deblock:
        b += "1" + "0" + "1"
    else:
        b += "0"
    b += "0" + ("1" if modify else "0") + ue(0) + "0" + "0"
    return nal(34, rbsp_finish(b))


def make_slice_header(first=True, nal_type=19, dep=False, addr_rs=0, total_ctb=1,
                      slice_type=2, poc=0, poc_bits=4, qp_delta=0, sao=False,
                      sao_y=False, sao_c=False, across_slices=False,
                      entry_offsets=None, st_ref=None, p_has_ep=False,
                      lt_sps_entries=None, lt_pic_entries=None, temporal=False):
    idr = nal_type in (19, 20)
    b = "1" if first else "0"
    if idr:
        b += "0"
    b += ue(0)
    if not first:
        if dep is not None:
            b += "1" if dep else "0"
        w = (total_ctb - 1).bit_length()
        if w > 0:
            b += f"{addr_rs:0{w}b}"
    if not dep:
        b += ue(slice_type)
        if not idr:
            b += f"{poc:0{poc_bits}b}"
            # inline short_term_ref_pic_set
            b += "0"
            neg = st_ref or []
            b += ue(len(neg)) + ue(0)
            prev = 0
            for d in neg:
                b += ue(abs(d - prev) - 1) + "1"
                prev = d
            if lt_sps_entries is not None or lt_pic_entries is not None:
                if lt_sps_entries:
                    b += ue(len(lt_sps_entries))
                b += ue(len(lt_pic_entries or []))
                for poc_lsb, used, has_msb, cycle in (lt_pic_entries or []):
                    b += f"{poc_lsb:0{poc_bits}b}" + ("1" if used else "0")
                    b += "1" + ue(cycle) if has_msb else "0"
            if temporal:
                b += "0"
        if sao:
            b += ("1" if sao_y else "0") + ("1" if sao_c else "0")
        if slice_type != 2:
            b += "0"  # num_ref_idx_active_override_flag
            b += ue(0)  # five_minus_max_num_merge_cand
        b += se(qp_delta)
        if across_slices and (sao_y or sao_c or True):
            b += "1"
    if p_has_ep:
        eps = entry_offsets or []
        b += ue(len(eps))
        if eps:
            mx = max(e - 1 for e in eps)
            width = max(1, mx.bit_length())
            b += ue(width - 1)
            for e in eps:
                b += f"{e - 1:0{width}b}"
    b += "1"
    b += "0" * (-len(b) % 8)
    return b


def encode_dc_coeff(enc, val, color=False, tu_log=5):
    """Code a single non-zero DC coefficient at (0, 0) in a 16x16 or 32x32 TU."""
    offset = 15 if color else 3 * (tu_log - 2) + (tu_log - 1) // 4
    enc.bin(LAST_X + offset, 0)
    enc.bin(LAST_Y + offset, 0)
    mag = abs(val)
    neg = 1 if val < 0 else 0
    gt1_base = GT1 + (16 if color else 0)
    gt2_base = GT2 + (4 if color else 0)
    gt1 = 1 if mag > 1 else 0
    enc.bin(gt1_base + 1, gt1)
    if gt1:
        gt2 = 1 if mag > 2 else 0
        enc.bin(gt2_base, gt2)
    enc.bypass(neg)
    if mag > 2:
        rem = mag - 3
        if rem < 3:
            for _ in range(rem):
                enc.bypass(1)
            enc.bypass(0)
        else:
            # Rice param 0: prefix >= 3 encodes 2 + (1 << (prefix - 3)) + suffix
            prefix = 3
            while rem >= 2 + (1 << (prefix - 2)):
                prefix += 1
            for _ in range(prefix):
                enc.bypass(1)
            enc.bypass(0)
            suf = rem - (2 + (1 << (prefix - 3)))
            enc.raw(suf, prefix - 3)


def encode_intra_ctu(enc, x, y, ctu_log, min_cu_log, mode, chroma_same=True,
                     dc_luma=0, dc_cb=0, dc_cr=0, sao_info=None,
                     depth_avail_l=False, depth_avail_t=False,
                     prev_a=1, prev_b=1, qp_delta=None, is_p=False,
                     skip_avail_l=False, skip_avail_t=False,
                     sao_can_l=False, sao_can_t=False):
    if sao_info is not None:
        kind_tag = sao_info[0]
        if kind_tag == "merge_l":
            assert sao_can_l
            enc.bin(SAO_MERGE, 1)
        elif kind_tag == "merge_t":
            assert sao_can_t
            if sao_can_l:
                enc.bin(SAO_MERGE, 0)
            enc.bin(SAO_MERGE, 1)
        elif kind_tag == "bo":
            _, start, vals = sao_info
            if sao_can_l:
                enc.bin(SAO_MERGE, 0)
            if sao_can_t:
                enc.bin(SAO_MERGE, 0)
            enc.bin(SAO_TYPE, 1)
            enc.raw(0, 1)  # BO (kind=1)
            for v in vals:
                mag = abs(v)
                for _ in range(mag):
                    enc.bypass(1)
                if mag < 7:
                    enc.bypass(0)
            for v in vals:
                if v != 0:
                    enc.bypass(1 if v < 0 else 0)
            enc.raw(start, 5)
            # chroma SAO off
            enc.bin(SAO_TYPE, 0)
        elif kind_tag == "eo":
            _, eo_cls, vals = sao_info
            if sao_can_l:
                enc.bin(SAO_MERGE, 0)
            if sao_can_t:
                enc.bin(SAO_MERGE, 0)
            enc.bin(SAO_TYPE, 1)
            enc.raw(1, 1)  # EO (kind=2)
            for v in vals:
                mag = abs(v)
                for _ in range(mag):
                    enc.bypass(1)
                if mag < 7:
                    enc.bypass(0)
            enc.raw(eo_cls, 2)
            enc.bin(SAO_TYPE, 0)
        else:
            if sao_can_l:
                enc.bin(SAO_MERGE, 0)
            if sao_can_t:
                enc.bin(SAO_MERGE, 0)
            enc.bin(SAO_TYPE, 0)
            enc.bin(SAO_TYPE, 0)

    if ctu_log > min_cu_log:
        enc.bin(SPLIT_CU, 0)
    if is_p:
        enc.bin(CU_SKIP + (1 if skip_avail_l else 0) + (1 if skip_avail_t else 0), 0)
        enc.bin(PRED_MODE, 1)  # MODE_INTRA
    if ctu_log == min_cu_log:
        enc.bin(PART, 1)  # 2Nx2N
    # Compute MPM choices matching H.265 8.4.2
    choices = [0, 1, 26]
    if prev_a != prev_b:
        choices[0], choices[1] = prev_a, prev_b
        if prev_a != 0 and prev_b != 0:
            choices[2] = 0
        elif prev_a != 1 and prev_b != 1:
            choices[2] = 1
    elif prev_a > 1:
        choices[0] = prev_a
        choices[1] = 2 + (prev_a + 29) % 32
        choices[2] = 2 + (prev_a - 1) % 32
    if mode in choices:
        enc.bin(PREV, 1)
        idx = choices.index(mode)
        if idx == 0:
            enc.bypass(0)
        elif idx == 1:
            enc.bypass(1)
            enc.bypass(0)
        else:
            enc.bypass(1)
            enc.bypass(1)
    else:
        enc.bin(PREV, 0)
        rem = mode
        for c in sorted(choices):
            if rem >= c:
                rem -= 1
        enc.raw(rem, 5)
    enc.bin(CHROMA, 0 if chroma_same else 1)
    if not chroma_same:
        enc.raw(0, 2)  # planar (or 34 if luma==0)
    # Transform tree (single TU, max_tu == ctu_log)
    # cbf_cb, cbf_cr
    enc.bin(CBF_C, 1 if dc_cb != 0 else 0)
    enc.bin(CBF_C, 1 if dc_cr != 0 else 0)
    enc.bin(CBF_Y + 1, 1 if dc_luma != 0 else 0)
    if qp_delta is not None and (dc_luma != 0 or dc_cb != 0 or dc_cr != 0):
        if qp_delta == 0:
            enc.bin(DELTA_QP, 0)
        else:
            enc.bin(DELTA_QP, 1)
            mag = abs(qp_delta)
            assert 1 <= mag <= 4
            for k in range(1, mag):
                enc.bin(DELTA_QP + 1, 1)
            enc.bin(DELTA_QP + 1, 0)
            enc.bypass(1 if qp_delta < 0 else 0)
    if dc_luma != 0:
        encode_dc_coeff(enc, dc_luma, False, ctu_log)
    if dc_cb != 0:
        encode_dc_coeff(enc, dc_cb, True, ctu_log - 1)
    if dc_cr != 0:
        encode_dc_coeff(enc, dc_cr, True, ctu_log - 1)


def encode_skip_ctu(enc, ctu_log, min_cu_log, skip_avail_l=False, skip_avail_t=False):
    if ctu_log > min_cu_log:
        enc.bin(SPLIT_CU, 0)
    enc.bin(CU_SKIP + (1 if skip_avail_l else 0) + (1 if skip_avail_t else 0), 1)
    enc.bin(MERGE_IDX, 0)


def tile_scan_maps(cols, rows, col_w, row_h):
    col_bd = [0]
    for w in col_w:
        col_bd.append(col_bd[-1] + w)
    row_bd = [0]
    for h in row_h:
        row_bd.append(row_bd[-1] + h)
    rs_to_ts = []
    tile_id_rs = []
    for rs in range(cols * rows):
        bx, by = rs % cols, rs // cols
        tx = next(i for i in range(len(col_w)) if bx < col_bd[i + 1])
        ty = next(j for j in range(len(row_h)) if by < row_bd[j + 1])
        ts = sum(row_h[ty] * col_w[i] for i in range(tx))
        ts += sum(cols * row_h[j] for j in range(ty))
        ts += (by - row_bd[ty]) * col_w[tx] + (bx - col_bd[tx])
        rs_to_ts.append(ts)
        tile_id_rs.append(ty * len(col_w) + tx)
    ts_to_rs = [0] * (cols * rows)
    for rs, ts in enumerate(rs_to_ts):
        ts_to_rs[ts] = rs
    return rs_to_ts, ts_to_rs, tile_id_rs


def build_tiled_idr(col_w, row_h, ctu=32, qp=24, uniform=True, with_ep=True,
                    loop_across_tiles=True, sao=False, deblock=True,
                    split_segments=None):
    """Build a valid multi-tile HEVC IDR bitstream with distinct per-tile patterns.

    split_segments: optional list of (ts_start, is_dep) starting at 0.
    """
    cols = sum(col_w)
    rows = sum(row_h)
    w, h = cols * ctu, rows * ctu
    ctu_log = ctu.bit_length() - 1
    rs_to_ts, ts_to_rs, tile_id_rs = tile_scan_maps(cols, rows, col_w, row_h)
    total = cols * rows
    if split_segments is None:
        split_segments = [(0, False)]
    dependent_enabled = any(dep for _, dep in split_segments)

    vps = make_vps()
    sps = make_sps(w, h, ctu=ctu, min_cu=8, sao=sao)
    pps = make_pps(dependent=dependent_enabled, init_qp=qp,
                   tiles=(len(col_w), len(row_h)), uniform=uniform,
                   col_w=col_w, row_h=row_h,
                   loop_across_tiles=loop_across_tiles, deblock=deblock,
                   sao_flag=sao)

    # Distinct mode/residual per CTB so tile scan order & neighbor isolation matter.
    modes = {}
    slice_of = {}
    cur_slice = 0
    saved_state = None
    out = bytearray(vps + sps + pps)
    prev_tile = None
    for seg_i, (ts_start, is_dep) in enumerate(split_segments):
        ts_end = split_segments[seg_i + 1][0] if seg_i + 1 < len(split_segments) else total
        if not is_dep:
            cur_slice = ts_to_rs[ts_start]
            states = init_states(qp, 0)
            enc = CabacEnc(states)
        else:
            start_tile = tile_id_rs[ts_to_rs[ts_start]]
            if start_tile != prev_tile:
                enc = CabacEnc(init_states(qp, 0))
            else:
                enc = CabacEnc(saved_state)
        tile_bitstrs = []
        ep_offsets = []
        for ts in range(ts_start, ts_end):
            rs = ts_to_rs[ts]
            rx, ry = rs % cols, rs // cols
            tid = tile_id_rs[rs]
            slice_of[rs] = cur_slice
            same_l = rx > 0 and slice_of.get(rs - 1) == cur_slice and tile_id_rs[rs - 1] == tid
            same_t = ry > 0 and slice_of.get(rs - cols) == cur_slice and tile_id_rs[rs - cols] == tid
            prev_a = modes[rs - 1] if same_l else 1
            prev_b = 1  # top of CTU always uses DC mode in H.265 MPM
            mode = (tid * 7 + rx * 3 + ry * 5) % 35
            dc_y = 20 + ((tid * 19 + rx * 11 + ry * 13) % 40) - 20
            if dc_y == 0:
                dc_y = 9
            dc_cb = (tid * 5 - rx * 3 + 4) if (rx + ry) % 2 == 0 else 0
            dc_cr = (ry * 6 - tid * 4 - 3) if (rx + tid) % 2 == 0 else 0
            sao_info = None
            if sao:
                if same_l and rx % 2 == 1:
                    sao_info = ("merge_l",)
                elif same_t and ry % 2 == 1:
                    sao_info = ("merge_t",)
                elif tid % 2 == 0:
                    sao_info = ("eo", tid % 4, [2, 1, 1, 2])
                else:
                    sao_info = ("bo", (tid * 3) % 28, [3, -2, 1, -1])
            encode_intra_ctu(enc, rx * ctu, ry * ctu, ctu_log, 3, mode,
                             chroma_same=False, dc_luma=dc_y, dc_cb=dc_cb, dc_cr=dc_cr,
                             sao_info=sao_info, prev_a=prev_a, prev_b=prev_b,
                             sao_can_l=same_l, sao_can_t=same_t)
            modes[rs] = mode
            prev_tile = tid
            is_last_in_seg = (ts + 1 == ts_end)
            enc.terminate(1 if is_last_in_seg else 0)
            if is_last_in_seg:
                saved_state = list(enc.states)
                tile_bitstrs.append(enc.to_bitstr())
            elif tile_id_rs[ts_to_rs[ts + 1]] != tid:
                enc.terminate(1)
                bs = enc.to_bitstr()
                tile_bitstrs.append(bs)
                ep_offsets.append(esc_len(bs))
                enc = CabacEnc(init_states(qp, 0))
        hdr = make_slice_header(first=(ts_start == 0), nal_type=19,
                                dep=(is_dep if dependent_enabled and ts_start > 0 else None),
                                addr_rs=ts_to_rs[ts_start], total_ctb=total,
                                slice_type=2, sao=sao, sao_y=sao, sao_c=sao,
                                entry_offsets=(ep_offsets if with_ep else []),
                                p_has_ep=True)
        out += nal(19, hdr + "".join(tile_bitstrs))
    return bytes(out)


def build_dep_chain_idr(cols=4, rows=2, ctu=32, qp=24, dep_flags=None,
                        qp_deltas=None, sao=False, deblock=True):
    """Single-tile picture split across arbitrary non-row-aligned slice segments."""
    if dep_flags is None:
        # (addr_rs, is_dep)
        dep_flags = [(0, False), (2, True), (5, False), (7, True)]
    if qp_deltas is None:
        qp_deltas = [0, 0, 4, 0]
    w, h = cols * ctu, rows * ctu
    ctu_log = ctu.bit_length() - 1
    total = cols * rows
    vps = make_vps()
    sps = make_sps(w, h, ctu=ctu, min_cu=8, sao=sao)
    pps = make_pps(dependent=True, init_qp=qp, delta_qp=False,
                   across_slices=False, deblock=deblock, sao_flag=sao)
    out = bytearray(vps + sps + pps)
    modes = {}
    slice_of = {}
    cur_slice = 0
    cur_qp = qp
    saved_state = None
    for idx, (start, is_dep) in enumerate(dep_flags):
        end = dep_flags[idx + 1][0] if idx + 1 < len(dep_flags) else total
        if not is_dep:
            cur_slice = start
            cur_qp = qp + qp_deltas[idx]
            enc = CabacEnc(init_states(cur_qp, 0))
        else:
            enc = CabacEnc(saved_state)
        for rs in range(start, end):
            rx, ry = rs % cols, rs // cols
            slice_of[rs] = cur_slice
            same_l = rx > 0 and slice_of.get(rs - 1) == cur_slice
            same_t = ry > 0 and slice_of.get(rs - cols) == cur_slice
            prev_a = modes[rs - 1] if same_l else 1
            mode = (rs * 11 + 2) % 35
            dc_y = 5 + ((rs * 17) % 35) - 17
            if dc_y == 0:
                dc_y = 11
            dc_cb = 8 if rs % 3 == 0 else 0
            dc_cr = -6 if rs % 2 == 1 else 0
            sao_info = None
            if sao:
                if same_l and rs % 3 == 1:
                    sao_info = ("merge_l",)
                elif same_t and rs % 3 == 2:
                    sao_info = ("merge_t",)
                else:
                    sao_info = ("bo", (rs * 5) % 28, [2, -1, 3, -2])
            encode_intra_ctu(enc, rx * ctu, ry * ctu, ctu_log, 3, mode,
                             chroma_same=False, dc_luma=dc_y, dc_cb=dc_cb, dc_cr=dc_cr,
                             sao_info=sao_info, prev_a=prev_a, prev_b=1,
                             sao_can_l=same_l, sao_can_t=same_t)
            modes[rs] = mode
            is_last = (rs + 1 == end)
            enc.terminate(1 if is_last else 0)
            if is_last:
                saved_state = list(enc.states)
        hdr = make_slice_header(first=(start == 0), nal_type=19,
                                dep=(is_dep if start > 0 else None),
                                addr_rs=start, total_ctb=total, slice_type=2,
                                qp_delta=qp_deltas[idx], sao=sao, sao_y=sao, sao_c=sao)
        out += nal(19, hdr + enc.to_bitstr())
    return bytes(out)


def build_tiled_p_sequence(col_w=(1, 1), row_h=(1, 1), ctu=32, qp=24):
    """IDR followed by a multi-tile P-slice using skip and intra at tile boundaries."""
    cols, rows = sum(col_w), sum(row_h)
    w, h = cols * ctu, rows * ctu
    ctu_log = ctu.bit_length() - 1
    rs_to_ts, ts_to_rs, tile_id_rs = tile_scan_maps(cols, rows, col_w, row_h)
    total = cols * rows
    vps = make_vps()
    sps = make_sps(w, h, ctu=ctu, min_cu=8, sao=False)
    pps = make_pps(dependent=False, init_qp=qp, tiles=(len(col_w), len(row_h)),
                   uniform=False, col_w=col_w, row_h=row_h,
                   loop_across_tiles=False, deblock=True)
    out = bytearray(vps + sps + pps)
    # Frame 0: IDR
    idr_bytes = build_tiled_idr(col_w, row_h, ctu=ctu, qp=qp, uniform=False,
                                with_ep=True, loop_across_tiles=False, sao=False, deblock=True)
    # Replace only the VCL slice from idr_bytes (keep our shared headers)
    idr_nal = [u for u in re.split(rb"\x00\x00\x00?\x01", idr_bytes)[1:] if u[0] >> 1 == 19][0]
    out += b"\x00\x00\x00\x01" + idr_nal
    # Frame 1: P-slice (POC=1, ref=[-1]), alternating skip and intra across tiles
    enc = CabacEnc(init_states(qp, 1))
    tile_bitstrs, ep_offsets = [], []
    skipped = {}
    modes = {}
    for ts in range(total):
        rs = ts_to_rs[ts]
        rx, ry = rs % cols, rs // cols
        tid = tile_id_rs[rs]
        same_l = rx > 0 and tile_id_rs[rs - 1] == tid
        same_t = ry > 0 and tile_id_rs[rs - cols] == tid
        if tid % 2 == 0:
            encode_skip_ctu(enc, ctu_log, 3,
                            skip_avail_l=same_l and skipped.get(rs - 1, False),
                            skip_avail_t=same_t and skipped.get(rs - cols, False))
            skipped[rs] = True
            modes[rs] = 1
        else:
            encode_intra_ctu(enc, rx * ctu, ry * ctu, ctu_log, 3, 26,
                             chroma_same=True, dc_luma=15, is_p=True,
                             prev_a=(modes[rs - 1] if same_l else 1), prev_b=1,
                             skip_avail_l=same_l and skipped.get(rs - 1, False),
                             skip_avail_t=same_t and skipped.get(rs - cols, False))
            skipped[rs] = False
            modes[rs] = 26
        is_last = (ts + 1 == total)
        enc.terminate(1 if is_last else 0)
        if is_last:
            tile_bitstrs.append(enc.to_bitstr())
        elif tile_id_rs[ts_to_rs[ts + 1]] != tid:
            enc.terminate(1)
            bs = enc.to_bitstr()
            tile_bitstrs.append(bs)
            ep_offsets.append(esc_len(bs))
            enc = CabacEnc(init_states(qp, 1))
    hdr = make_slice_header(first=True, nal_type=1, addr_rs=0, total_ctb=total,
                            slice_type=1, poc=1, poc_bits=4, st_ref=[-1],
                            entry_offsets=ep_offsets, p_has_ep=True)
    out += nal(1, hdr + "".join(tile_bitstrs))
    return bytes(out)


def build_dep_p_sequence(cols=4, rows=2, ctu=32, qp=24):
    """IDR followed by a P-slice split into independent + dependent segments."""
    w, h = cols * ctu, rows * ctu
    ctu_log = ctu.bit_length() - 1
    total = cols * rows
    vps = make_vps()
    sps = make_sps(w, h, ctu=ctu, min_cu=8, sao=False)
    pps = make_pps(dependent=True, init_qp=qp, across_slices=False, deblock=True)
    out = bytearray(vps + sps + pps)
    idr_bytes = build_dep_chain_idr(cols=cols, rows=rows, ctu=ctu, qp=qp,
                                    dep_flags=[(0, False)], qp_deltas=[0],
                                    sao=False, deblock=True)
    idr_nal = [u for u in re.split(rb"\x00\x00\x00?\x01", idr_bytes)[1:] if u[0] >> 1 == 19][0]
    out += b"\x00\x00\x00\x01" + idr_nal
    skipped = {}
    modes = {}
    saved_state = None
    for idx, (start, is_dep, end) in enumerate([(0, False, 3), (3, True, total)]):
        enc = CabacEnc(init_states(qp, 1) if not is_dep else saved_state)
        for rs in range(start, end):
            rx, ry = rs % cols, rs // cols
            same_l = rx > 0
            same_t = ry > 0
            if rs % 2 == 0:
                encode_skip_ctu(enc, ctu_log, 3,
                                skip_avail_l=same_l and skipped.get(rs - 1, False),
                                skip_avail_t=same_t and skipped.get(rs - cols, False))
                skipped[rs] = True
                modes[rs] = 1
            else:
                encode_intra_ctu(enc, rx * ctu, ry * ctu, ctu_log, 3, 10 + rs,
                                 chroma_same=True, dc_luma=12 - rs, is_p=True,
                                 prev_a=(modes[rs - 1] if same_l else 1), prev_b=1,
                                 skip_avail_l=same_l and skipped.get(rs - 1, False),
                                 skip_avail_t=same_t and skipped.get(rs - cols, False))
                skipped[rs] = False
                modes[rs] = 10 + rs
            is_last = (rs + 1 == end)
            enc.terminate(1 if is_last else 0)
            if is_last:
                saved_state = list(enc.states)
        hdr = make_slice_header(first=(start == 0), nal_type=1,
                                dep=(is_dep if start > 0 else None),
                                addr_rs=start, total_ctb=total, slice_type=1,
                                poc=1, poc_bits=4, st_ref=[-1])
        out += nal(1, hdr + enc.to_bitstr())
    return bytes(out)


def rewrite_to_ltr(source, mode="sps_lt"):
    """Promote frame 0 (POC 0) of a real libx265 stream to a long-term reference."""
    trace = subprocess.run(["ffmpeg", "-i", source, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, text=True, capture_output=True).stderr
    lt_flag_pos = int(re.search(r"(\d+)\s+long_term_ref_pics_present_flag\s+0 = 0", trace)[1])
    poc_bits = int(re.search(r"log2_max_pic_order_cnt_lsb_minus4\s+[01]+ = (\d+)", trace)[1]) + 4
    headers = trace.split("Slice Segment Header")[1:]
    out = bytearray()
    si = 0
    for unit in re.split(rb"\x00\x00\x00?\x01", source.read_bytes())[1:]:
        kind = unit[0] >> 1
        raw = "".join(f"{b:08b}" for b in unit.replace(b"\x00\x00\x03", b"\x00\x00"))
        if kind == 33:
            assert raw[lt_flag_pos] == "0"
            if mode == "overflow_lt_sps":
                insert = "1" + ue(33) + (f"{0:0{poc_bits}b}1" * 33)
            elif mode in ("sps_lt", "missing_lt", "wrong_msb"):
                insert = "1" + ue(1) + f"{0:0{poc_bits}b}" + "1"
            else:
                insert = "1" + ue(0)
            raw = raw[:lt_flag_pos] + insert + raw[lt_flag_pos + 1:].rstrip("0")
            unit = pack(raw)
        elif kind < 32:
            sec = headers[si].split("Packet:")[0]
            si += 1
            fields = {name: (int(pos), int(val)) for pos, name, val in
                      re.findall(r"(\d+)\s+(\S+)\s+[01]+ = (\d+)", sec)}
            if "slice_pic_order_cnt_lsb" in fields:
                poc = fields["slice_pic_order_cnt_lsb"][1]
                st_neg = fields["num_negative_pics"][1]
                st_pos = fields.get("num_positive_pics", (0, 0))[1]
                neg = []
                d = 0
                for k in range(st_neg):
                    d -= fields[f"delta_poc_s0_minus1[{k}]"][1] + 1
                    u = fields[f"used_by_curr_pic_s0_flag[{k}]"][1]
                    neg.append((d, u))
                pos_list = []
                d = 0
                for k in range(st_pos):
                    d += fields[f"delta_poc_s1_minus1[{k}]"][1] + 1
                    u = fields[f"used_by_curr_pic_s1_flag[{k}]"][1]
                    pos_list.append((d, u))
                st_start = fields["short_term_ref_pic_set_sps_flag"][0]
                if "slice_temporal_mvp_enabled_flag" in fields:
                    st_end = fields["slice_temporal_mvp_enabled_flag"][0]
                elif "slice_sao_luma_flag" in fields:
                    st_end = fields["slice_sao_luma_flag"][0]
                else:
                    st_end = fields["num_ref_idx_active_override_flag"][0]
                align = fields["alignment_bit_equal_to_one"][0]
                # Check if POC 0 is in ST RPS (delta == -poc)
                target = -poc
                match_zero = [u for (dx, u) in neg if dx == target]
                if mode == "missing_lt" and poc == 2:
                    lt_bits = ue(0) + ue(1) + f"{13:0{poc_bits}b}" + "10"
                elif mode == "wrong_msb" and poc == 2:
                    lt_bits = ue(0) + ue(1) + f"{0:0{poc_bits}b}" + "11" + ue(1)
                elif match_zero and poc >= 2:
                    zero_used = match_zero[0]
                    neg = [(dx, u) for (dx, u) in neg if dx != target]
                    if mode == "sps_lt" and zero_used == 1:
                        # 1 SPS LT entry (index 0 bits since count==1), no delta_msb
                        lt_bits = ue(1) + ue(0) + "0"
                    elif mode == "sps_lt":
                        lt_bits = ue(0) + ue(1) + f"{0:0{poc_bits}b}" + "00"
                    elif mode == "inline_msb":
                        # 0 SPS entries, 1 inline LT entry with delta_poc_msb_present_flag=1, cycle=0
                        lt_bits = ue(1) + f"{0:0{poc_bits}b}" + str(zero_used) + "1" + ue(0)
                    else:
                        lt_bits = ue(0) + ue(1) + f"{0:0{poc_bits}b}" + str(zero_used) + "0"
                else:
                    lt_bits = (ue(0) + ue(0)) if mode in ("sps_lt", "missing_lt", "wrong_msb") else ue(0)
                st_bits = "0" + ue(len(neg)) + ue(len(pos_list))
                prev = 0
                for dx, u in neg:
                    st_bits += ue(abs(dx - prev) - 1) + str(u)
                    prev = dx
                prev = 0
                for dx, u in pos_list:
                    st_bits += ue(abs(dx - prev) - 1) + str(u)
                    prev = dx
                head = raw[:st_start] + st_bits + lt_bits + raw[st_end:align + 1]
                raw = head + "0" * (-len(head) % 8) + raw[align // 8 * 8 + 8:]
                unit = pack(raw)
        out += b"\x00\x00\x00\x01" + unit
    return bytes(out)


def verify_exact(cli, path, mode, pix_fmt="yuv420p"):
    expected = ffmpeg("-c:v", "hevc", "-i", path, "-fps_mode", "passthrough",
                      "-pix_fmt", pix_fmt, "-f", "rawvideo", "-")
    target = path.with_suffix(".raw")
    res = decode(cli, path, target, mode)
    assert res.returncode == 0, (path.name, mode, res.returncode, res.stderr.decode("utf-8", "replace"))
    actual = target.read_bytes()
    assert len(actual) == len(expected) > 0, (path.name, len(actual), len(expected))
    if actual != expected:
        step = 1 if pix_fmt == "yuv420p" else 2
        at = next(i for i in range(0, len(actual), step) if actual[i:i+step] != expected[i:i+step])
        diffs = sum(actual[i:i+step] != expected[i:i+step] for i in range(0, len(actual), step))
        raise AssertionError((path.name, mode, at // step, actual[at:at+8], expected[at:at+8], diffs))
    print(f"{path.name} ({mode}) exact {len(actual)} bytes")
    return actual


def reject(cli, root, data, mode, label):
    bad = root / f"bad_{label}.hevc"
    bad.write_bytes(data)
    out = root / "retained.raw"
    out.write_bytes(b"retain")
    res = decode(cli, bad, out, mode)
    assert res.returncode > 0 and b"ERR " in res.stderr, (label, mode, res)
    assert out.read_bytes() == b"retain", (label, "clobbered output")
    print(f"reject {label} ({mode}) ok")


def negative_qp_12(path):
    trace = subprocess.run(["ffmpeg", "-i", path, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, text=True, capture_output=True)
    positions = re.findall(r"(\d+)\s+slice_qp_delta\s+([01]+)\s+= -26\b", trace.stderr)
    assert len(positions) >= 1
    encoded = bytearray()
    for unit in re.split(rb"\x00\x00\x00?\x01", path.read_bytes())[1:]:
        if unit[0] < 64 and positions:
            pos, old = positions.pop(0)
            start = int(pos)
            raw = unit.replace(b"\0\0\3", b"\0\0")
            bits = "".join(f"{byte:08b}" for byte in raw)
            if bits[start:start+len(old)] == old:
                # -30 stays in 11 bits (ue = 60 -> 00000111100? No: -26 is ue 52 -> 11 bits,
                # -29 is ue 58 -> 11 bits, -31 is ue 62 -> 11 bits).
                # Wait: QP = 26 + (-31) = -5 (valid for 12-bit!).
                unit = pack(bits[:start] + f"{63:011b}" + bits[start+11:])
        encoded.extend(b"\0\0\0\1" + unit)
    return bytes(encoded)


def test_tiles(cli, root):
    p1 = root / "tiles_2x2_uniform.hevc"
    p1.write_bytes(build_tiled_idr([1, 1], [1, 1], ctu=32, uniform=True, with_ep=True,
                                   loop_across_tiles=True, sao=True, deblock=True))
    r_across = verify_exact(cli, p1, "hevc-video")

    p2 = root / "tiles_2x2_isolated.hevc"
    p2.write_bytes(build_tiled_idr([1, 1], [1, 1], ctu=32, uniform=True, with_ep=True,
                                   loop_across_tiles=False, sao=True, deblock=True))
    r_iso = verify_exact(cli, p2, "hevc-video")
    assert r_across != r_iso, "loop_filter_across_tiles_enabled_flag had no effect"

    p3 = root / "tiles_3x2_nonuniform.hevc"
    p3.write_bytes(build_tiled_idr([1, 2, 1], [1, 2], ctu=32, uniform=False, with_ep=True,
                                   loop_across_tiles=False, sao=True, deblock=True))
    verify_exact(cli, p3, "hevc-video")

    p4 = root / "tiles_no_ep.hevc"
    p4.write_bytes(build_tiled_idr([1, 2], [1, 1], ctu=32, uniform=False, with_ep=False,
                                   loop_across_tiles=True, sao=False, deblock=True))
    verify_exact(cli, p4, "hevc-video")

    p5 = root / "tiles_p.hevc"
    p5.write_bytes(build_tiled_p_sequence((1, 1), (1, 1), ctu=32, qp=24))
    verify_exact(cli, p5, "hevc-video")

    # Negative: tiles + WPP forbidden simultaneously
    bad_wpp = make_vps() + make_sps(64, 64, ctu=32) + make_pps(tiles=(2, 2), wpp=True)
    reject(cli, root, bad_wpp, "hevc-video", "tiles_and_wpp")

    # Negative: column width sum >= PicWidthInCtbsY
    bad_col = (make_vps() + make_sps(64, 64, ctu=32) +
               make_pps(tiles=(2, 1), uniform=False, col_w=[2, 0], row_h=[2]))
    reject(cli, root, bad_col, "hevc-video", "tile_col_overflow")

    # Negative: row height sum >= PicHeightInCtbsY
    bad_row = (make_vps() + make_sps(64, 64, ctu=32) +
               make_pps(tiles=(1, 2), uniform=False, col_w=[2], row_h=[2, 0]))
    reject(cli, root, bad_row, "hevc-video", "tile_row_overflow")

    # Negative: num_tile_columns_minus1 >= PicWidthInCtbsY
    bad_cnt = make_vps() + make_sps(64, 64, ctu=32) + make_pps(tiles=(3, 1), uniform=True)
    reject(cli, root, bad_cnt, "hevc-video", "tile_count_overflow")

    # Negative: corrupted tile entry_point_offset_minus1 (leaving CABAC data intact)
    bad_ep = bytearray(p1.read_bytes())
    ep_trace = subprocess.run(["ffmpeg", "-i", p1, "-c", "copy", "-bsf:v", "trace_headers",
                               "-f", "null", "-"], check=True, text=True, capture_output=True).stderr
    ep_pos, ep_bits = re.findall(r"(\d+)\s+entry_point_offset_minus1\[0\]\s+([01]+)", ep_trace)[0]
    ep_start = re.search(rb"\x00\x00\x01\x26\x01", bad_ep).end() - 2
    ep_bit = int(ep_pos) + len(ep_bits) - 1
    assert b"\0\0\3" not in bad_ep[ep_start:ep_start + ep_bit // 8 + 1]
    bad_ep[ep_start + ep_bit // 8] ^= 128 >> (ep_bit % 8)
    reject(cli, root, bytes(bad_ep), "hevc-video", "tile_bad_entry_point")

    # Negative: truncated tile bitstream
    reject(cli, root, p1.read_bytes()[:-4], "hevc-video", "tile_truncated")


def test_dependent_slices(cli, root):
    p1 = root / "dep_chain.hevc"
    p1.write_bytes(build_dep_chain_idr(cols=4, rows=2, ctu=32, qp=24,
                                       dep_flags=[(0, False), (2, True), (5, False), (7, True)],
                                       qp_deltas=[0, 0, 4, 0], sao=True, deblock=True))
    verify_exact(cli, p1, "hevc-video")

    # Mix independent mid-tile slice, dependent mid-tile slice, and dependent
    # slice crossing tile boundaries. Start independent slice 3 at ts=8 (rs=8)
    # so every CTB in tile 3 has rs >= slice_addr_rs (FFmpeg 9.1 compares raw
    # rs rather than SliceAddrRs when checking intra availability across tiles).
    p2 = root / "dep_tiles.hevc"
    p2.write_bytes(build_tiled_idr([2, 2], [2, 2], ctu=32, uniform=True, with_ep=True,
                                   loop_across_tiles=False, sao=True, deblock=True,
                                   split_segments=[(0, False), (2, True), (4, True), (8, False), (13, True)]))
    verify_exact(cli, p2, "hevc-video")

    # Dependent slice segment inside a P-slice (inheriting reference lists and params)
    p3 = root / "dep_p.hevc"
    p3.write_bytes(build_dep_p_sequence())
    verify_exact(cli, p3, "hevc-video")

    # Negative: first slice segment with first_slice_segment_in_pic_flag == 0
    bad_first = (make_vps() + make_sps(64, 64, ctu=32) + make_pps(dependent=True) +
                 nal(19, make_slice_header(first=False, nal_type=19, dep=True, addr_rs=0, total_ctb=4)))
    reject(cli, root, bad_first, "hevc-video", "dep_first_slice")

    # Negative: slice_segment_address gap (0 -> 2 instead of 1)
    units = re.split(rb"\x00\x00\x00?\x01", p1.read_bytes())[1:]
    # Drop segment 1 so segment 2 jumps directly past it
    slice_idxs = [i for i, u in enumerate(units) if u[0] >> 1 < 32]
    gapped = b"".join(b"\x00\x00\x00\x01" + u for i, u in enumerate(units) if i != slice_idxs[1])
    reject(cli, root, gapped, "hevc-video", "dep_gap")

    # Negative: truncated dependent slice segment
    reject(cli, root, p1.read_bytes()[:-5], "hevc-video", "dep_truncated")


def test_ltr(cli, root):
    base = root / "ltr_base.hevc"
    stream(base, "testsrc2=size=128x96:rate=12", 8, "ref=4:bframes=0:temporal-mvp=1")
    for mode in ("sps_lt", "inline_msb"):
        path = root / f"ltr_{mode}.hevc"
        path.write_bytes(rewrite_to_ltr(base, mode))
        verify_exact(cli, path, "hevc-video")

    # Test POC wrap-around (poc_bits=4 => period 16) with frame 0 retained as LTR across frame 17!
    wrap_base = root / "ltr_wrap_base.hevc"
    stream(wrap_base, "testsrc2=size=128x96:rate=12", 18, "ref=4:bframes=0:temporal-mvp=1")
    wrap_path = root / "ltr_wrap_msb.hevc"
    wrap_path.write_bytes(rewrite_to_ltr(wrap_base, "inline_msb"))
    verify_exact(cli, wrap_path, "hevc-video")

    # Verify B-frames + temporal MVP with a long-term reference present in DPB
    b_base = root / "ltr_b_base.hevc"
    stream(b_base, "testsrc2=size=128x96:rate=12", 10, "ref=4:bframes=2:b-adapt=0:temporal-mvp=1")
    b_ltr = root / "ltr_b.hevc"
    b_ltr.write_bytes(rewrite_to_ltr(b_base, "sps_lt"))
    verify_exact(cli, b_ltr, "hevc-video")

    reject(cli, root, rewrite_to_ltr(base, "missing_lt"), "hevc-video", "ltr_missing")
    reject(cli, root, rewrite_to_ltr(base, "wrong_msb"), "hevc-video", "ltr_wrong_msb")
    reject(cli, root, rewrite_to_ltr(base, "overflow_lt_sps"), "hevc-video", "ltr_sps_overflow")


def test_main10_and_main12(cli, root):
    source = "testsrc2=size=174x106:rate=12"
    off = "no-sao=1:no-deblock=1"
    # 10-bit sanity check
    p10 = root / "m10.hevc"
    ffmpeg("-f", "lavfi", "-i", source + ",format=yuv420p10le", "-pix_fmt", "yuv420p10le",
           "-c:v", "libx265", "-x265-params",
           "log-level=error:pools=none:frame-threads=1:wpp=0:keyint=30:ref=3:bframes=2:b-adapt=0",
           "-frames:v", "6", "-crf", "23", p10)
    verify_exact(cli, p10, "hevc-main10", "yuv420p10le")

    # 12-bit suite across intra, lossless/tskip, SAO+deblock, inter, B-frames, WPP+slices, weighted pred, MP4
    last_12 = None
    for name, src, count, flags in [
        ("m12_flat", "color=blue:size=64x64", 1, off),
        ("m12_intra", source, 2, off + ":keyint=1"),
        ("m12_fine", source, 2, "qp=0:aq-mode=0:tskip=1"),
        ("m12_sao", source, 5, "ref=3:rect=1:scaling-list=default"),
        ("m12_fade", source + ",fade=t=in:s=0:n=8", 8, "ref=3:weightp=1:weightb=1:bframes=2:b-adapt=0"),
        ("m12_ordered", "testsrc2=size=258x194:rate=17", 11,
         "pools=2:wpp=1:slices=2:ref=3:bframes=3:b-adapt=0"),
    ]:
        path = root / f"{name}.hevc"
        params = ("log-level=error:pools=none:frame-threads=1:wpp=0:keyint=30:"
                  "open-gop=0:ref=1:bframes=0:scenecut=0:" + flags)
        ffmpeg("-f", "lavfi", "-i", src + ",format=yuv420p12le", "-pix_fmt", "yuv420p12le",
               "-c:v", "libx265", "-x265-params", params, "-frames:v", str(count),
               "-crf", "22", path)
        actual = verify_exact(cli, path, "hevc-main12", "yuv420p12le")
        last_12 = path
        if name == "m12_fine":
            changed = root / "m12_neg_qp.hevc"
            changed.write_bytes(negative_qp_12(path))
            assert verify_exact(cli, changed, "hevc-main12", "yuv420p12le") != actual
        if name == "m12_sao":
            assert any(x & 15 for x in actual[::2]), "expected non-zero 12-bit LSBs"
            for tag in ("hvc1", "hev1"):
                movie = root / f"m12_{tag}.mp4"
                ffmpeg("-i", path, "-c", "copy", "-tag:v", tag, movie)
                assert verify_exact(cli, movie, "mp4-hevc-main12", "yuv420p12le") == actual
                reject(cli, root, movie.read_bytes(), "mp4-hevc-main10", f"m12_{tag}_as_10")

    # Depth mismatches & unsupported bit depth (14-bit)
    reject(cli, root, last_12.read_bytes(), "hevc-video", "m12_as_8")
    reject(cli, root, last_12.read_bytes(), "hevc-main10", "m12_as_10")
    reject(cli, root, p10.read_bytes(), "hevc-main12", "m10_as_12")
    bad_14 = make_vps() + make_sps(64, 64, ctu=32, bit_depth=14) + make_pps()
    reject(cli, root, bad_14, "hevc-main12", "depth_14")


def exercise(cli, root):
    test_tiles(cli, root)
    test_dependent_slices(cli, root)
    test_ltr(cli, root)
    test_main10_and_main12(cli, root)
    print("ALL HEVC HELIUM2 TESTS PASSED")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        exercise(str(Path(sys.argv[1]).resolve()), Path(folder))
