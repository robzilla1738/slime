"""Helium-2 AV1 tests: Profile 2 12-bit (4:2:0, 4:2:2, 4:4:4, mono), super-resolution
(§5.9.8 / §7.16), and film grain synthesis (§5.9.30 / §7.20).
Compares every decoded stream byte-for-byte against FFmpeg libdav1d (and dav1d).
"""
import base64
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import zlib

# Compact zlib-compressed AV1 default CDF tables (q-level 2 for base_q=64, plus
# non-coeff, tx, mv, inter, compound, blend, and mask banks). Validated independently
# by both dav1d and ffmpeg libdav1d on every generated OBU stream.
_CDF_B64 = (
    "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"
)


def _unpack_cdfs():
    raw = zlib.decompress(base64.b64decode(_CDF_B64))
    pos = 0
    out = []
    for _ in range(10):
        (n,) = struct.unpack_from("<H", raw, pos)
        pos += 2
        out.append(list(struct.unpack_from(f"<{n}H", raw, pos)))
        pos += 2 * n
    assert pos == len(raw)
    return out


(
    DEFAULT_CDF, TX_CDF, COEFF_L2_CDF, JOINT_CDF, MV_CDF,
    COPY_TX_CDF, VIDEO_CDF, COMPOUND_CDF, BLEND_CDF, MASK_CDF,
) = _unpack_cdfs()

PART8, PART16, PART32, PART64 = 0, 20, 64, 108
SKIP, Y_MODE, UV_CFL, UV = 188, 197, 547, 742
ZERO, EOB, EXTRA, DC, BASE_EOB, BASE, BR = 1243, 1282, 1306, 1360, 1378, 1410, 1830
TXB_SKIP, EOB_PT_16, EOB_EXTRA, DC_SIGN = 3064, 3259, 3465, 3735
COEFF_BASE_EOB, COEFF_BASE, COEFF_BR = 3753, 3913, 6013
IS_INTER, COMP_MODE, SINGLE_REF, NEW_MV, ZERO_MV = 56, 68, 83, 137, 155
MV_CLASS0_FR, MV_CLASS0_HP = 252, 282
COMP_REF_TYPE, UNI_COMP_REF, COMPOUND_MODE = 303, 363, 390
SCAN4 = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15]


def encode_leb128(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def obu(obu_type, payload):
    return bytes([(obu_type << 3) | 2]) + encode_leb128(len(payload)) + payload


class BitWriter:
    def __init__(self):
        self.bits = []

    def f(self, n, v):
        for i in range(n - 1, -1, -1):
            self.bits.append((v >> i) & 1)

    def align(self):
        while len(self.bits) % 8:
            self.bits.append(0)

    def trailing(self):
        self.bits.append(1)
        self.align()

    def to_bytes(self):
        out = bytearray()
        for i in range(0, len(self.bits), 8):
            b = 0
            for j in range(8):
                b = (b << 1) | self.bits[i + j]
            out.append(b)
        return bytes(out)


class Av1Enc:
    """Exact arbitrary-precision AV1 multisymbol range encoder with §8.2.5 stop bit."""
    def __init__(self):
        self.low = 0
        self.rng = 32768
        self.bits = 0

    def _norm(self):
        assert self.rng > 0
        while self.rng < 32768:
            self.rng <<= 1
            self.low <<= 1
            self.bits += 1

    def sym(self, s, cdf, base, n):
        assert 0 <= s < n
        rng = self.rng
        u = rng if s == 0 else ((rng >> 8) * ((32768 - cdf[base + s - 1]) >> 6) >> 1) + 4 * (n - s)
        v = 0 if s == n - 1 else ((rng >> 8) * ((32768 - cdf[base + s]) >> 6) >> 1) + 4 * (n - s - 1)
        assert u > v
        self.low += rng - u
        self.rng = u - v
        self._norm()

    def bin(self, one, prob):
        rng = self.rng
        th = ((rng >> 8) * (prob >> 6) >> 1) + 4
        if one:
            self.low += rng - th
            self.rng = th
        else:
            self.rng = rng - th
        self._norm()

    def lit(self, b):
        self.bin(bool(b), 16384)

    def lits(self, n, val):
        for i in range(n - 1, -1, -1):
            self.lit((val >> i) & 1)

    def subexp(self, v, size, k):
        start, bits = 0, k
        while True:
            width = 1 << bits
            if size - start <= 3 * width:
                n = size - start
                length = (n - 1).bit_length()
                cutoff = (1 << length) - n
                val = v - start
                if val < cutoff:
                    self.lits(length - 1, val)
                else:
                    val2 = val + cutoff
                    self.lits(length - 1, val2 >> 1)
                    self.lit(val2 & 1)
                return
            if v < start + width:
                self.lit(0)
                self.lits(bits, v - start)
                return
            self.lit(1)
            if start != 0:
                bits += 1
            start += width

    def lr_coeff(self, target, low, size, k, last):
        r = last - low
        if r * 2 <= size:
            y = target - low
            v = y if y > 2 * r else ((y - r) * 2 if y >= r else (r - y) * 2 - 1)
        else:
            end = size - 1
            y = low + end - target
            rr = end - r
            v = y if y > 2 * rr else ((y - rr) * 2 if y >= rr else (rr - y) * 2 - 1)
        self.subexp(v, size, k)

    def done(self):
        lo, hi = self.low, self.low + self.rng
        p = max(0, (lo - 0x3FFF + 0x7FFF) >> 15)
        if (p << 15) + 0x3FFF < lo:
            p += 1
        assert lo <= (p << 15) + 0x3FFF < hi
        raw = (p << 1) | 1
        t = self.bits
        nbytes = (t + 1 + 7) // 8
        raw <<= nbytes * 8 - (t + 1)
        return raw.to_bytes(nbytes, "big")


def make_cdf():
    cdf = list(DEFAULT_CDF)
    cdf.extend(TX_CDF)
    cdf.extend(COEFF_L2_CDF)
    mv_base = len(cdf)
    cdf.extend(JOINT_CDF)
    cdf.extend(MV_CDF)
    cdf.extend(MV_CDF)
    cdf.extend(COPY_TX_CDF)
    video_base = len(cdf)
    cdf.extend(VIDEO_CDF)
    cdf.extend(COMPOUND_CDF)
    cdf.extend(BLEND_CDF)
    cdf.extend(MASK_CDF)
    cdf.extend([
        5622, 7893, 16093, 18233, 27809, 28373, 32533, 32768, 0,
        14274, 18230, 22557, 24935, 29980, 30851, 32344, 32768, 0,
        27527, 28487, 28723, 28890, 32397, 32647, 32679, 32768, 0,
        16384, 32768, 0, 16384, 32768, 0, 16384, 32768, 0,
    ])
    rest_base = len(cdf)
    cdf.extend([11570, 32768, 0, 16855, 32768, 0, 9413, 22581, 32768, 0])
    return cdf, mv_base, video_base, rest_base


def zero_ctx(top, left, chroma, whole):
    if chroma:
        return (7 if whole else 10) + int(top != 0) + int(left != 0)
    if whole:
        return 0
    a, b = max(top, left), min(top, left)
    if a == 0:
        return 1
    if b == 0:
        return 2 if a <= 3 else 3
    if a <= 3:
        return 4
    return 5 if b <= 3 else 6


def coeff_cat(pos, v, high):
    r, c = pos // 4, pos % 4
    dx, dy = [1, 0, 1, 2, 0], [0, 1, 1, 0, 2]
    cnt, lim = (3, 15) if high else (5, 3)
    s = sum(min(lim, v[(r + dy[k]) * 4 + c + dx[k]])
            for k in range(cnt) if c + dx[k] < 4 and r + dy[k] < 4)
    s = (s + 1) // 2
    if high:
        return (0 if pos == 0 else (7 if r < 2 and c < 2 else 14)) + min(6, s)
    if pos == 0:
        return 0
    return (1 if r + c == 1 else (6 if r + c <= 3 else 21)) + min(4, s)


def enc_seq(max_w, max_h, *, profile=2, bd=12, sx=1, sy=1, mono=False,
            superres=False, cdef=False, restoration=False, grain=False,
            matrix=2, full=False):
    w = BitWriter()
    w.f(3, profile)
    w.f(1, 0)  # still_picture
    w.f(1, 0)  # reduced_still_picture_header
    w.f(1, 0)  # timing_info
    w.f(1, 0)  # initial_display_delay
    w.f(5, 0)  # operating_points_cnt_minus_1
    w.f(12, 0)  # operating_point_idc
    w.f(5, 8)  # seq_level_idx
    w.f(1, 0)  # seq_tier
    wb, hb = max_w.bit_length(), max_h.bit_length()
    w.f(4, wb - 1)
    w.f(4, hb - 1)
    w.f(wb, max_w - 1)
    w.f(hb, max_h - 1)
    w.f(1, 0)  # frame_id_numbers
    w.f(1, 0)  # 64x64 SB
    w.f(1, 0)  # filter_intra
    w.f(1, 0)  # intra_edge_filter
    w.f(1, 0)  # interintra
    w.f(1, 0)  # masked
    w.f(1, 0)  # warped
    w.f(1, 0)  # dual_filter
    w.f(1, 1)  # enable_order_hint
    w.f(1, 0)  # jnt_comp
    w.f(1, 0)  # ref_frame_mvs
    w.f(1, 1)  # seq_choose_screen
    w.f(1, 1)  # seq_choose_integer
    w.f(3, 3)  # order_hint_bits = 4
    w.f(1, int(superres))
    w.f(1, int(cdef))
    w.f(1, int(restoration))
    high_bd = bd > 8
    w.f(1, int(high_bd))
    if profile == 2 and high_bd:
        w.f(1, int(bd == 12))
    if profile != 1:
        w.f(1, int(mono))
    else:
        mono = False
    w.f(1, 1)  # color_description_present
    w.f(8, 1)  # CP_BT_709
    w.f(8, 13 if matrix == 0 else 1)  # TC_SRGB for MC_IDENTITY
    w.f(8, matrix)
    if mono:
        w.f(1, int(full))
    elif matrix != 0:
        w.f(1, int(full))
        if profile == 0:
            sx, sy = 1, 1
        elif profile == 1:
            sx, sy = 0, 0
        elif bd == 12:
            w.f(1, sx)
            if sx:
                w.f(1, sy)
        else:
            sx, sy = 1, 0
        if sx and sy:
            w.f(2, 0)
    if not mono:
        w.f(1, 0)  # separate_uv_delta_q
    w.f(1, int(grain))
    w.trailing()
    return obu(1, w.to_bytes())


def write_grain(w, g, *, mono=False, sx=1, sy=1, inter=False):
    w.f(1, int(g["apply"]))
    if not g["apply"]:
        return
    w.f(16, g["seed"])
    update = g.get("update", True)
    if inter:
        w.f(1, int(update))
    if not update:
        w.f(3, g["ref_idx"])
        return
    yp = g.get("y_pts", [])
    w.f(4, len(yp))
    for vx, vy in yp:
        w.f(8, vx)
        w.f(8, vy)
    cfl = g.get("cfl", False)
    if not mono:
        w.f(1, int(cfl))
    cbp, crp = g.get("cb_pts", []), g.get("cr_pts", [])
    if not mono and not cfl and not (sx == 1 and sy == 1 and len(yp) == 0):
        w.f(4, len(cbp))
        for vx, vy in cbp:
            w.f(8, vx)
            w.f(8, vy)
        w.f(4, len(crp))
        for vx, vy in crp:
            w.f(8, vx)
            w.f(8, vy)
    w.f(2, g.get("scaling_minus_8", 0))
    lag = g.get("ar_lag", 0)
    w.f(2, lag)
    pos_l = 2 * lag * (lag + 1)
    pos_c = pos_l + (1 if len(yp) > 0 else 0)
    if len(yp) > 0:
        for v in g.get("ar_y", [0] * pos_l):
            w.f(8, v + 128)
    if not mono and (cfl or len(cbp) > 0):
        for v in g.get("ar_cb", [0] * pos_c):
            w.f(8, v + 128)
    if not mono and (cfl or len(crp) > 0):
        for v in g.get("ar_cr", [0] * pos_c):
            w.f(8, v + 128)
    w.f(2, g.get("ar_shift_minus_6", 0))
    w.f(2, g.get("grain_scale_shift", 0))
    if not mono and len(cbp) > 0:
        w.f(8, g.get("cb_mult", 128))
        w.f(8, g.get("cb_luma_mult", 192))
        w.f(9, g.get("cb_offset", 256))
    if not mono and len(crp) > 0:
        w.f(8, g.get("cr_mult", 128))
        w.f(8, g.get("cr_luma_mult", 192))
        w.f(9, g.get("cr_offset", 256))
    w.f(1, int(g.get("overlap", True)))
    w.f(1, int(g.get("clip_restricted", True)))


def enc_fh(max_w, max_h, *, inter=False, shown=True, showable=False,
           override_size=False, fw=None, fh=None, found_ref=None,
           sr_present=False, sr_denom=8,
           mono=False, sx=1, sy=1,
           base_q=0, lf=(0, 0, 0, 0),
           cdef_present=False, cdef_damping=3, cdef_bits=0, cdef_strengths=(),
           lr_present=False, lr_types=(0, 0, 0), lr_shift=0, lr_uv_half=False,
           ref_select=False, refresh=0xFF, refs=(0, 0, 0, 0, 0, 0, 0), primary=0, hint=0,
           grain_present=False, grain=None):
    w = BitWriter()
    w.f(1, 0)  # show_existing_frame
    w.f(2, 1 if inter else 0)
    w.f(1, int(shown))
    if not shown:
        w.f(1, int(showable))
    if inter:
        w.f(1, 0)  # error_resilient
    w.f(1, 1)  # disable_cdf_update
    w.f(1, 0)  # allow_screen_content
    w.f(1, int(override_size))
    w.f(4, hint)
    if inter:
        w.f(3, primary)
        w.f(8, refresh)
        w.f(1, 0)  # short signaling
        for s in refs:
            w.f(3, s)
    used_ref = False
    if inter and override_size:
        for i in range(7):
            hit = (found_ref == i)
            w.f(1, int(hit))
            if hit:
                used_ref = True
                break
    if not used_ref:
        if override_size:
            w.f(max_w.bit_length(), fw - 1)
            w.f(max_h.bit_length(), fh - 1)
        if sr_present:
            w.f(1, int(sr_denom > 8))
            if sr_denom > 8:
                w.f(3, sr_denom - 9)
        w.f(1, 0)  # render_and_frame_size_different
    elif sr_present:
        w.f(1, int(sr_denom > 8))
        if sr_denom > 8:
            w.f(3, sr_denom - 9)
    if inter:
        w.f(1, 1)  # allow_high_precision_mv
        w.f(1, 0)  # is_filter_switchable
        w.f(2, 0)  # EIGHTTAP_REGULAR
        w.f(1, 0)  # is_motion_mode_switchable
    eff_w = fw if (override_size and not used_ref) else max_w
    eff_h = fh if (override_size and not used_ref) else max_h
    coded_w = (eff_w * 8 + sr_denom // 2) // sr_denom if (sr_present and sr_denom > 8) else eff_w
    w.f(1, 1)  # uniform_tile_spacing_flag
    if (((coded_w + 7) // 8 * 2) + 15) // 16 > 1:
        w.f(1, 0)
    if (((eff_h + 7) // 8 * 2) + 15) // 16 > 1:
        w.f(1, 0)
    w.f(8, base_q)
    for _ in range(1 if mono else 3):
        w.f(1, 0)
    w.f(1, 0)  # qmatrix
    w.f(1, 0)  # segmentation
    if base_q > 0:
        w.f(1, 0)  # delta_q
        w.f(6, lf[0])
        w.f(6, lf[1])
        if not mono and (lf[0] or lf[1]):
            w.f(6, lf[2])
            w.f(6, lf[3])
        w.f(3, 0)  # sharpness
        w.f(1, 0)  # delta_lf
        if cdef_present:
            w.f(2, cdef_damping - 3)
            w.f(2, cdef_bits)
            for i in range(1 << cdef_bits):
                w.f(6, cdef_strengths[i][0])
                if not mono:
                    w.f(6, cdef_strengths[i][1])
        if lr_present:
            nplanes = 1 if mono else 3
            for p in range(nplanes):
                w.f(2, lr_types[p])
            if any(lr_types[:nplanes]):
                if lr_shift == 0:
                    w.f(1, 0)
                else:
                    w.f(1, 1)
                    w.f(1, lr_shift - 1)
                if not mono and (lr_types[1] or lr_types[2]) and sx == 1 and sy == 1:
                    w.f(1, int(lr_uv_half))
        w.f(1, 0)  # tx_mode_select
    if inter:
        w.f(1, int(ref_select))
    w.f(1, 1)  # reduced_tx_set
    if inter:
        for _ in range(7):
            w.f(1, 0)
    if grain_present and (shown or showable):
        write_grain(w, grain or {"apply": False}, mono=mono, sx=sx, sy=sy, inter=inter)
    w.align()
    return w.to_bytes()


def enc_coeffs_4x4(enc, cdf, p, vals, quant, tx_kind, top_l, left_l, top_s, left_s, whole):
    nz = [i for i in range(16) if vals[SCAN4[i]] != 0]
    ctx = zero_ctx(top_l, left_l, p != 0, whole)
    skip_base = (TXB_SKIP + ctx * 3) if quant else (ZERO + ctx * 3)
    if not nz:
        enc.sym(1, cdf, skip_base, 2)
        return 0, 0
    enc.sym(0, cdf, skip_base, 2)
    color = min(1, p)
    if quant and p == 0:
        enc.sym({9: 0, 0: 1, 3: 2, 1: 3, 2: 4}[tx_kind], cdf, 2830, 5)
    end = max(nz) + 1
    pt = 1 if end == 1 else (2 if end == 2 else (3 if end <= 4 else (4 if end <= 8 else 5)))
    eob_base = (EOB_PT_16 + 2 * color * 6) if quant else (EOB + color * 12)
    enc.sym(pt - 1, cdf, eob_base, 5)
    if pt >= 3:
        shift = pt - 3
        extra = end - (2 << shift) - 1
        ex_base = (EOB_EXTRA if quant else EXTRA) + color * 27 + shift * 3
        enc.sym(extra >> shift, cdf, ex_base, 2)
        if shift:
            enc.lits(shift, extra & ((1 << shift) - 1))
    b_eob = (COEFF_BASE_EOB if quant else BASE_EOB) + color * 16
    b_all = (COEFF_BASE if quant else BASE) + color * 210
    b_br = (COEFF_BR if quant else BR) + color * 105
    v = [0] * 16
    for j in range(end):
        i = end - 1 - j
        pos = SCAN4[i]
        mag = abs(vals[pos])
        bl = min(3, mag)
        if j == 0:
            c = 0 if i == 0 else (1 if i <= 2 else (2 if i <= 4 else 3))
            enc.sym(bl - 1, cdf, b_eob + c * 4, 3)
        else:
            enc.sym(bl, cdf, b_all + coeff_cat(pos, v, False) * 5, 4)
        if bl == 3:
            rem = mag - 3
            for _ in range(4):
                st = min(3, rem)
                enc.sym(st, cdf, b_br + coeff_cat(pos, v, True) * 5, 4)
                rem -= st
                if st < 3:
                    break
        v[pos] = mag
    dc_base = (DC_SIGN if quant else DC) + 9 * color
    tot, ds = 0, 0
    for i in range(end):
        pos = SCAN4[i]
        val = vals[pos]
        if val == 0:
            continue
        if pos == 0:
            sg = top_s + left_s
            c = 1 if sg < 0 else (2 if sg > 0 else 0)
            enc.sym(int(val < 0), cdf, dc_base + c * 3, 2)
            ds = -1 if val < 0 else 1
        else:
            enc.lit(int(val < 0))
        mag = abs(val)
        if mag >= 15:
            x = mag - 14
            cnt = x.bit_length() - 1
            for _ in range(cnt):
                enc.lit(0)
            enc.lit(1)
            if cnt:
                enc.lits(cnt, x - (1 << cnt))
        tot = min(63, tot + mag)
    return tot, ds


def enc_lr_unit(enc, cdf, rest_base, mode, chroma, kind, taps, sgr_set, wide, source, prev):
    if mode == 2:
        enc.sym(kind, cdf, rest_base, 2)
    elif mode == 3:
        enc.sym(0 if kind == 0 else 1, cdf, rest_base + 3, 2)
    else:
        enc.sym(kind, cdf, rest_base + 6, 3)
    if kind == 1:
        lows = [-5, -23, -17]
        for pass_idx in range(2):
            for j in range(3):
                i = pass_idx * 3 + j
                if chroma and j == 0:
                    prev["taps"][i] = 0
                else:
                    enc.lr_coeff(taps[i], lows[j], 16 << j, j + 1, prev["taps"][i])
                    prev["taps"][i] = taps[i]
    elif kind == 2:
        enc.lits(4, sgr_set)
        if not (10 <= sgr_set < 14):
            enc.lr_coeff(wide, -96, 128, 4, prev["wide"])
            prev["wide"] = wide
        else:
            prev["wide"] = 0
        if sgr_set < 14:
            enc.lr_coeff(source, -32, 128, 4, prev["source"])
            prev["source"] = source
        else:
            prev["source"] = 95


def enc_intra_tile(fw, fh, *, base_q=0, mono=False, sx=1, sy=1,
                   up_w=None, sr_denom=8,
                   lr_types=(0, 0, 0), lr_shift=0, lr_fn=None,
                   cdef_bits=0, cdef_idx=0, block_fn=None, split_all=False):
    cdf, _, _, rest_base = make_cdf()
    enc = Av1Enc()
    mi_w, mi_h, sb = (fw + 7) // 8 * 2, (fh + 7) // 8 * 2, 16
    sx_arr = [1, 2 if sx else 1, 2 if sx else 1]
    sy_arr = [1, 2 if sy else 1, 2 if sy else 1]
    planes = 1 if mono else 3
    use_sr = up_w is not None
    eff_up_w = up_w if use_sr else fw
    lr_size = [64 << lr_shift] * 3
    lr_rows, lr_cols = [0] * 3, [0] * 3
    for p in range(planes):
        if lr_types[p]:
            pw = (eff_up_w + sx_arr[p] - 1) // sx_arr[p]
            ph = (fh + sy_arr[p] - 1) // sy_arr[p]
            lr_cols[p] = max(1, (pw + lr_size[p] // 2) // lr_size[p])
            lr_rows[p] = max(1, (ph + lr_size[p] // 2) // lr_size[p])
    top_ext, left_ext = [16] * (mi_w + 4), [16] * (mi_h + 4)
    top_lvl = [[0] * (mi_w + 4) for _ in range(3)]
    left_lvl = [[0] * (mi_h + 4) for _ in range(3)]
    top_sgn = [[0] * (mi_w + 4) for _ in range(3)]
    left_sgn = [[0] * (mi_h + 4) for _ in range(3)]
    cdef_done = [[False] * ((mi_w + 15) // 16) for _ in range((mi_h + 15) // 16)]

    def emit_leaf(x, y, n):
        enc.sym(0, cdf, SKIP, 2)
        if base_q > 0 and not cdef_done[y // 16][x // 16]:
            enc.lits(cdef_bits, cdef_idx)
            for jj in range(y // 16, (min(y + n, mi_h) + 15) // 16):
                for ii in range(x // 16, (min(x + n, mi_w) + 15) // 16):
                    cdef_done[jj][ii] = True
        enc.sym(0, cdf, Y_MODE, 13)
        chroma = (not mono) and ((n >= sx_arr[1] or x % sx_arr[1] != 0) and (n >= sy_arr[1] or y % sy_arr[1] != 0))
        if chroma:
            cfl = (n <= sx_arr[1] and n <= sy_arr[1]) if base_q == 0 else (n <= 8)
            enc.sym(0, cdf, UV_CFL if cfl else UV, 14 if cfl else 13)
        for cy in range(max(1, n // 16)):
            for cx in range(max(1, n // 16)):
                x0, y0 = x + cx * 16, y + cy * 16
                for p in range(3 if chroma else 1):
                    psx, psy = sx_arr[p], sy_arr[p]
                    pw_b, ph_b = max(1, n // psx), max(1, n // psy)
                    ex = min(mi_w // psx, x0 // psx + min(16 // psx, pw_b))
                    ey = min(mi_h // psy, y0 // psy + min(16 // psy, ph_b))
                    if base_q == 0:
                        for jj in range(y0 // psy, ey):
                            for ii in range(x0 // psx, ex):
                                vals = block_fn(p, ii, jj) if block_fn else [0] * 16
                                nl, ns = enc_coeffs_4x4(enc, cdf, p, vals, False, 0,
                                                        top_lvl[p][ii], left_lvl[p][jj],
                                                        top_sgn[p][ii], left_sgn[p][jj],
                                                        pw_b == 1 and ph_b == 1)
                                top_lvl[p][ii] = left_lvl[p][jj] = nl
                                if ns:
                                    top_sgn[p][ii] = left_sgn[p][jj] = ns
                    else:
                        tw_b = min(pw_b, 16 if p == 0 else 8)
                        th_b = min(ph_b, 16 if p == 0 else 8)
                        jj = y0 // psy
                        while jj < ey:
                            ii = x0 // psx
                            while ii < ex:
                                if tw_b == 1 and th_b == 1 and block_fn is not None:
                                    vals, tkind = block_fn(p, ii, jj)
                                    nl, ns = enc_coeffs_4x4(enc, cdf, p, vals, True, tkind,
                                                            top_lvl[p][ii], left_lvl[p][jj],
                                                            top_sgn[p][ii], left_sgn[p][jj],
                                                            pw_b == tw_b and ph_b == th_b)
                                    top_lvl[p][ii] = left_lvl[p][jj] = nl
                                    if ns:
                                        top_sgn[p][ii] = left_sgn[p][jj] = ns
                                else:
                                    tl = max(top_lvl[p][ii:min(mi_w // psx, ii + tw_b)], default=0)
                                    ll = max(left_lvl[p][jj:min(mi_h // psy, jj + th_b)], default=0)
                                    ctx = zero_ctx(tl, ll, p != 0, pw_b == tw_b and ph_b == th_b)
                                    sz = ((tw_b * 4).bit_length() + (th_b * 4).bit_length() - 1) // 2 - 2
                                    enc.sym(1, cdf, TXB_SKIP + (sz * 13 + ctx) * 3, 2)
                                    for a in range(ii, min(mi_w // psx, ii + tw_b)):
                                        top_lvl[p][a] = 0
                                    for a in range(jj, min(mi_h // psy, jj + th_b)):
                                        left_lvl[p][a] = 0
                                ii += tw_b
                            jj += th_b
        for a in range(x, min(mi_w, x + n)):
            top_ext[a] = n
        for a in range(y, min(mi_h, y + n)):
            left_ext[a] = n

    def part(x, y, n):
        if x >= mi_w or y >= mi_h:
            return
        if n == 1:
            emit_leaf(x, y, 1)
            return
        half = n // 2
        rows, cols = y + half < mi_h, x + half < mi_w
        offsets = [PART8, PART16, PART32, PART64]
        count = 4 if n == 2 else (8 if n == 32 else 10)
        ctx = int(y > 0 and top_ext[x] < n) + 2 * int(x > 0 and left_ext[y] < n)
        base = offsets[n.bit_length() - 2] + ctx * (count + 1)
        if not rows and not cols:
            for i in range(4):
                part(x + (i % 2) * half, y + (i // 2) * half, half)
            return
        if rows and cols:
            if not split_all:
                enc.sym(0, cdf, base, count)
                emit_leaf(x, y, n)
                return
            enc.sym(3, cdf, base, count)
            for i in range(4):
                part(x + (i % 2) * half, y + (i // 2) * half, half)
            return
        subset = [2, 3, 4, 6, 7, 9] if cols else [1, 3, 4, 5, 6, 8]
        enc.bin(True, sum(cdf[base + i] - cdf[base + i - 1] for i in subset if i < count))
        for i in range(4):
            part(x + (i % 2) * half, y + (i // 2) * half, half)

    prev_lr = [{"taps": [3, -7, 15, 3, -7, 15], "wide": -32, "source": 31} for _ in range(3)]
    for r in range(0, mi_h, sb):
        for c in range(0, mi_w, sb):
            for p in range(planes):
                if not lr_types[p]:
                    continue
                row = (r * (4 // sy_arr[p]) + lr_size[p] - 1) // lr_size[p]
                rows = min(lr_rows[p], ((r + sb) * (4 // sy_arr[p]) + lr_size[p] - 1) // lr_size[p])
                num = (4 // sx_arr[p]) * sr_denom if use_sr else 4 // sx_arr[p]
                den = lr_size[p] * 8 if use_sr else lr_size[p]
                col = (c * num + den - 1) // den
                cols = min(lr_cols[p], ((c + sb) * num + den - 1) // den)
                for jj in range(row, rows):
                    for ii in range(col, cols):
                        lp = lr_fn(p, ii, jj)
                        enc_lr_unit(enc, cdf, rest_base, lr_types[p], p != 0, lp["kind"],
                                    lp.get("taps", (3, -7, 15, 3, -7, 15)),
                                    lp.get("set", 0), lp.get("wide", -32), lp.get("source", 31),
                                    prev_lr[p])
            part(c, r, sb)
    return enc.done()


def enc_inter_64x64(*, compound=False, frac_mv=None):
    cdf, mv_base, video_base, _ = make_cdf()
    enc = Av1Enc()
    enc.sym(0, cdf, PART64, 10)
    enc.sym(1, cdf, SKIP, 2)
    enc.sym(1, cdf, video_base + IS_INTER, 2)
    if compound:
        enc.sym(1, cdf, video_base + COMP_MODE + 3, 2)
        enc.sym(0, cdf, video_base + COMP_REF_TYPE + 6, 2)
        enc.sym(0, cdf, video_base + UNI_COMP_REF + 9, 2)
        enc.sym(0, cdf, video_base + UNI_COMP_REF + 12, 2)
        enc.sym(6, cdf, video_base + COMPOUND_MODE, 8)
    else:
        enc.sym(0, cdf, video_base + SINGLE_REF + 18, 2)
        enc.sym(0, cdf, video_base + SINGLE_REF + 24, 2)
        enc.sym(0, cdf, video_base + SINGLE_REF + 27, 2)
        if frac_mv is None:
            enc.sym(1, cdf, video_base + NEW_MV, 2)
            enc.sym(0, cdf, video_base + ZERO_MV, 2)
        else:
            dx8, dy8 = frac_mv
            enc.sym(0, cdf, video_base + NEW_MV, 2)
            enc.sym(3, cdf, mv_base, 4)
            for val, comp in [(dy8, 0), (dx8, 1)]:
                base = mv_base + 5 + comp * 48
                enc.sym(int(val < 0), cdf, base, 2)
                enc.sym(0, cdf, base + 3, 11)
                mag = abs(val) - 1
                whole, rem = mag // 8, mag % 8
                enc.sym(whole, cdf, base + 15, 2)
                enc.sym(rem // 2, cdf, video_base + MV_CLASS0_FR + 10 * comp + 5 * whole, 4)
                enc.sym(rem % 2, cdf, video_base + MV_CLASS0_HP + 3 * comp, 2)
    return enc.done()


def run_cli(cli, td, name, payload, cmd, extra_args=()):
    inp = td / name
    out = td / "out.raw"
    inp.write_bytes(payload)
    res = subprocess.run(
        [cli, cmd, inp.name, out.name, *extra_args],
        cwd=td,
        env={**os.environ, "SLIME_GRANT_FS_ROOT": str(td)},
        capture_output=True,
        text=True,
        timeout=30,
    )
    return res, out


def check_exact(cli, td, name, payload, cmd, pix_fmt, *, check_12b_range=False):
    res, out = run_cli(cli, td, name, payload, cmd)
    inp = td / name
    d = subprocess.run(["dav1d", "-i", str(inp), "-o", str(td / "chk.y4m")],
                       capture_output=True, text=True, timeout=15)
    assert d.returncode == 0, (name, "dav1d rejected", d.stderr)
    expected = subprocess.check_output(
        ["ffmpeg", "-loglevel", "error", "-c:v", "libdav1d", "-i", str(inp),
         "-fps_mode", "passthrough", "-pix_fmt", pix_fmt, "-f", "rawvideo", "-"],
        timeout=15,
    )
    assert res.returncode == 0, (name, cmd, res.returncode, res.stderr)
    actual = out.read_bytes()
    assert len(actual) == len(expected), (name, len(actual), len(expected))
    if actual != expected:
        pos = next(i for i, (a, b) in enumerate(zip(actual, expected)) if a != b)
        raise AssertionError((name, pos, actual[pos:pos + 8].hex(), expected[pos:pos + 8].hex()))
    if check_12b_range:
        words = [int.from_bytes(actual[i:i + 2], "little") for i in range(0, len(actual), 2)]
        assert any(w & 15 for w in words), (name, "missing non-zero low 4 bits")
        assert max(words) > 2048 and min(words) < 2048, (name, min(words), max(words))
    print(f"PASS {name} ({len(actual)} bytes exact)")
    return actual


def svt_obu(td, name, size, pix_fmt, frames, svt_params):
    out = td / name
    src = f"testsrc2=size={size}:rate=12,format={pix_fmt}"
    subprocess.run([
        "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", src,
        "-frames:v", str(frames), "-c:v", "libsvtav1", "-preset", "10",
        "-pix_fmt", pix_fmt, "-crf", "32", "-svtav1-params", svt_params,
        "-f", "obu", str(out),
    ], check=True, capture_output=True)
    return out.read_bytes()


def test_all(cli):
    with tempfile.TemporaryDirectory() as tmp:
        td = Path(tmp)

        def wht_pat(base, step):
            def fn(p, i, j):
                o = [0] * 16
                o[0] = ((i * 313 + j * 733 + p * 89 + base) % 3901) - 1950
                if step and (i + j) % 2 == 0:
                    o[1] = 17
                return o
            return fn

        def q_pat(p, i, j):
            qc = [0] * 16
            if p == 0:
                qc[0] = 450 if (i + j) % 2 == 0 else -420
                qc[1], qc[4], qc[5] = 180, -160, 85
                return qc, (3 if i % 2 == 1 else 0)
            qc[0] = 90 if (i + j) % 2 == 0 else -90
            qc[1] = 25
            return qc, 0

        # 1. Profile 2 12-bit lossless (4:2:0, 4:2:2, 4:4:4, monochrome)
        for label, sx, sy, mono, pf in [
            ("p2_12b_420_ll.obu", 1, 1, False, "yuv420p12le"),
            ("p2_12b_422_ll.obu", 1, 0, False, "yuv422p12le"),
            ("p2_12b_444_ll.obu", 0, 0, False, "yuv444p12le"),
            ("p2_12b_mono_ll.obu", 1, 1, True, "gray12le"),
        ]:
            s = enc_seq(16, 16, profile=2, bd=12, sx=sx, sy=sy, mono=mono)
            fh = enc_fh(16, 16, mono=mono, sx=sx, sy=sy, base_q=0)
            t = enc_intra_tile(16, 16, base_q=0, mono=mono, sx=sx, sy=sy, block_fn=wht_pat(1800, True), split_all=True)
            check_exact(cli, td, label, obu(2, b"") + s + obu(6, fh + t), "av1-main12", pf, check_12b_range=True)

        # 2. Profile 2 12-bit quantized (DCT+ADST, deblock, CDEF incl. 4:2:2 Cdef_Uv_Dir, Wiener, SGR, switchable)
        for label, sx, sy, mono, pf, lr_types, lr_fn in [
            ("p2_12b_q_adst.obu", 1, 1, False, "yuv420p12le", (0, 0, 0), None),
            ("p2_12b_wiener.obu", 1, 1, False, "yuv420p12le", (2, 2, 2),
             lambda p, i, j: {"kind": 1, "taps": (2, -5, 19, -1, 3, 21) if p == 0 else (0, -4, 16, 0, -3, 15)}),
            ("p2_12b_sgr.obu", 1, 1, False, "yuv420p12le", (3, 3, 3),
             lambda p, i, j: {"kind": 2, "set": 3 if p == 0 else 11, "wide": -20 if p == 0 else 0, "source": 40 if p == 0 else 35}),
            ("p2_12b_switch.obu", 1, 1, False, "yuv420p12le", (1, 1, 1),
             lambda p, i, j: {"kind": 1 if (i + j) % 2 == 0 else 2, "taps": (1, -6, 17, 2, -4, 18), "set": 5, "wide": -15, "source": 25}),
            ("p2_12b_422_cdef_lr.obu", 1, 0, False, "yuv422p12le", (2, 3, 2),
             lambda p, i, j: {"kind": 1 if p != 1 else 2, "taps": (2, -4, 14, 1, -3, 12), "set": 14, "wide": -10, "source": 95}),
            ("p2_12b_444_lr.obu", 0, 0, False, "yuv444p12le", (3, 2, 3),
             lambda p, i, j: {"kind": 2 if p != 1 else 1, "taps": (0, -5, 16, 0, -4, 14), "set": 2, "wide": -25, "source": 30}),
            ("p2_12b_mono_lr.obu", 1, 1, True, "gray12le", (3, 0, 0),
             lambda p, i, j: {"kind": 2, "set": 6, "wide": -18, "source": 42}),
        ]:
            s = enc_seq(16, 16, profile=2, bd=12, sx=sx, sy=sy, mono=mono, cdef=True, restoration=True)
            fh = enc_fh(16, 16, mono=mono, sx=sx, sy=sy, base_q=64, lf=(12, 12, 8, 8),
                        cdef_present=True, cdef_bits=1, cdef_strengths=[(19, 9), (7, 3)],
                        lr_present=True, lr_types=lr_types, lr_shift=0)
            t = enc_intra_tile(16, 16, base_q=64, mono=mono, sx=sx, sy=sy,
                               lr_types=lr_types, lr_fn=lr_fn, cdef_bits=1, cdef_idx=0,
                               block_fn=q_pat, split_all=True)
            check_exact(cli, td, label, obu(2, b"") + s + obu(6, fh + t), "av1-main12", pf, check_12b_range=True)

        # 3. 12-bit fractional NEWMV (InterRound0=5, InterRound1=9), compound (InterPostRound=2), IVF, MP4, still12, depth
        sc = enc_seq(64, 64, profile=2, bd=12, sx=1, sy=1)
        t0 = enc_intra_tile(64, 64, base_q=0, block_fn=wht_pat(0, False), split_all=True)
        t1 = enc_intra_tile(64, 64, base_q=0, block_fn=wht_pat(509, False), split_all=True)
        frac_stream = (obu(2, b"") + sc
                       + obu(6, enc_fh(64, 64, base_q=0, refresh=0x01, hint=0) + t0)
                       + obu(6, enc_fh(64, 64, inter=True, base_q=0, refresh=0x02, primary=0, hint=1) + enc_inter_64x64(frac_mv=(3, -5))))
        check_exact(cli, td, "p2_12b_frac_mv.obu", frac_stream, "av1-main12", "yuv420p12le", check_12b_range=True)
        comp_stream = (obu(2, b"") + sc
                       + obu(6, enc_fh(64, 64, base_q=0, refresh=0x01, hint=0) + t0)
                       + obu(6, enc_fh(64, 64, base_q=0, refresh=0x02, hint=1) + t1)
                       + obu(6, enc_fh(64, 64, inter=True, base_q=0, refresh=0x04, primary=0, hint=2,
                                       ref_select=True, refs=(0, 1, 0, 0, 0, 0, 0)) + enc_inter_64x64(compound=True)))
        check_exact(cli, td, "p2_12b_compound.obu", comp_stream, "av1-main12", "yuv420p12le", check_12b_range=True)

        pkts = [obu(2, b"") + sc + obu(6, enc_fh(64, 64, base_q=0, refresh=0x01, hint=0) + t0),
                obu(2, b"") + obu(6, enc_fh(64, 64, inter=True, base_q=0, refresh=0x02, primary=0, hint=1) + enc_inter_64x64(frac_mv=(3, -5)))]
        ivf_bytes = struct.pack("<4sHH4sHHIIII", b"DKIF", 0, 32, b"AV01", 64, 64, 12, 1, len(pkts), 0)
        for i, pk in enumerate(pkts):
            ivf_bytes += struct.pack("<IQ", len(pk), i) + pk
        ivf_path = td / "p2_12b.ivf"
        ivf_path.write_bytes(ivf_bytes)
        mp4_path = td / "p2_12b.mp4"
        subprocess.run(["ffmpeg", "-loglevel", "error", "-i", str(ivf_path), "-c:v", "copy", str(mp4_path)], check=True)
        for pth, cmd in [(ivf_path, "av1-ivf-main12"), (mp4_path, "mp4-av1-main12")]:
            exp = subprocess.check_output(
                ["ffmpeg", "-loglevel", "error", "-c:v", "libdav1d", "-i", str(pth),
                 "-fps_mode", "passthrough", "-pix_fmt", "yuv420p12le", "-f", "rawvideo", "-"])
            res, out = run_cli(cli, td, pth.name, pth.read_bytes(), cmd)
            assert res.returncode == 0 and out.read_bytes() == exp, (cmd, res.returncode, res.stderr)
            print(f"PASS {pth.name} ({len(exp)} bytes exact)")

        res_s12, out_s12 = run_cli(cli, td, "still12.obu", pkts[0], "av1-still12")
        assert res_s12.returncode == 0 and "sub=2" in res_s12.stderr, (res_s12.returncode, res_s12.stderr)
        res_d12, out_d12 = run_cli(cli, td, "still12.obu", pkts[0], "av1-depth12")
        assert res_d12.returncode == 0 and out_d12.read_bytes() == out_s12.read_bytes()
        print("PASS av1-still12 & av1-depth12")

        # 4. Super-resolution: SVT-AV1 real inter+intra (8b & 10b, aligned 192x128) + odd UpscaledWidth + active LR + scaled ref
        for label, pf, params, cmd in [
            ("svt_sr8_d12.obu", "yuv420p", "superres-mode=1:superres-denom=12:superres-kf-denom=12", "av1-video"),
            ("svt_sr10_d11_14.obu", "yuv420p10le", "superres-mode=1:superres-denom=11:superres-kf-denom=14", "av1-main10"),
            ("svt_fg8.obu", "yuv420p", "film-grain=12:film-grain-denoise=0", "av1-video"),
            ("svt_fg10.obu", "yuv420p10le", "film-grain=18:film-grain-denoise=1", "av1-main10"),
            ("svt_both10.obu", "yuv420p10le", "superres-mode=1:superres-denom=12:film-grain=14", "av1-main10"),
        ]:
            check_exact(cli, td, label, svt_obu(td, label, "192x128", pf, 5, params), cmd, pf)

        for label, bd, prof, pf, cmd, up_w, h, denom, bq, lr_types in [
            ("sr8_odd_131x97_d12_w.obu", 8, 0, "yuv420p", "av1-video", 131, 97, 12, 64, (2, 2, 2)),
            ("sr8_odd_130x66_d9_w.obu", 8, 0, "yuv420p", "av1-video", 130, 66, 9, 64, (2, 2, 2)),
            ("sr8_odd_131x97_d16_w.obu", 8, 0, "yuv420p", "av1-video", 131, 97, 16, 64, (2, 2, 2)),
            ("sr10_odd_130x66_d9_sgr.obu", 10, 0, "yuv420p10le", "av1-main10", 130, 66, 9, 64, (3, 3, 3)),
            ("sr12_odd_131x97_d16_sw.obu", 12, 2, "yuv420p12le", "av1-main12", 131, 97, 16, 64, (1, 1, 1)),
            ("sr12_ll_131x97_d11.obu", 12, 2, "yuv420p12le", "av1-main12", 131, 97, 11, 0, (0, 0, 0)),
        ]:
            cw = (up_w * 8 + denom // 2) // denom
            s = enc_seq(up_w, h, profile=prof, bd=bd, sx=1, sy=1, superres=True, cdef=(bq > 0), restoration=(bq > 0))
            fh = enc_fh(up_w, h, sr_present=True, sr_denom=denom, base_q=bq,
                        lf=(10, 10, 6, 6) if bq else (0, 0, 0, 0),
                        cdef_present=(bq > 0), cdef_bits=1, cdef_strengths=[(15, 7), (5, 2)],
                        lr_present=(bq > 0), lr_types=lr_types, lr_shift=0)
            def lr_f(p, i, j, lt=lr_types):
                m = lt[p]
                kind = 1 if m == 2 else (2 if m == 3 else (1 if (i + j) % 2 == 0 else 2))
                return {"kind": kind, "taps": (2, -5, 19, -1, 3, 21) if p == 0 else (0, -4, 16, 0, -3, 15),
                        "set": 4, "wide": -16, "source": 35}
            def sr_bf(p, i, j):
                return [((i * 197 + j * 431 + p * 89) % 3001) - 1500] + [0] * 15
            t = enc_intra_tile(cw, h, base_q=bq, up_w=up_w, sr_denom=denom,
                               lr_types=lr_types, lr_fn=lr_f, cdef_bits=1, cdef_idx=0,
                               block_fn=(q_pat if bq else sr_bf), split_all=(cw <= 64 and h <= 64))
            check_exact(cli, td, label, obu(2, b"") + s + obu(6, fh + t), cmd, pf)

        # Inter frames referencing upscaled superres keyframes (4:2:0 and 4:2:2)
        for label, sx, sy, pf in [("sr12_inter_scaled_420.obu", 1, 1, "yuv420p12le"),
                                  ("sr12_inter_scaled_422.obu", 1, 0, "yuv422p12le")]:
            ssr = enc_seq(96, 64, profile=2, bd=12, sx=sx, sy=sy, superres=True)
            fs0 = enc_fh(96, 64, sr_present=True, sr_denom=12, base_q=0, sx=sx, sy=sy, refresh=0x01, hint=0)
            ts0 = enc_intra_tile(64, 64, base_q=0, sx=sx, sy=sy, up_w=96, sr_denom=12,
                                 block_fn=(wht_pat(0, False) if sy == 1 else None), split_all=(sy == 1))
            fs1 = enc_fh(96, 64, inter=True, override_size=True, found_ref=0, sr_present=True, sr_denom=12,
                         base_q=0, sx=sx, sy=sy, refresh=0x02, primary=0, hint=1)
            check_exact(cli, td, label, obu(2, b"") + ssr + obu(6, fs0 + ts0) + obu(6, fs1 + enc_inter_64x64(frac_mv=(3, -5))),
                        "av1-main12", pf)

        # 5. Film grain matrix (12-bit 4:2:0/4:2:2/4:4:4/mono/MC_IDENTITY, lag=0..3, CFL, num_y=0, overlap=0/1, clip=0/1)
        for label, sx, sy, mono, matrix, pf, g in [
            ("fg12_420_lag3.obu", 1, 1, False, 2, "yuv420p12le", {
                "apply": True, "seed": 0x1234, "y_pts": [(0, 20), (80, 120), (200, 60)],
                "cb_pts": [(0, 30), (128, 90)], "cr_pts": [(16, 25), (220, 110)],
                "scaling_minus_8": 1, "ar_lag": 3,
                "ar_y": [i * 3 - 30 for i in range(24)],
                "ar_cb": [i * 2 - 20 for i in range(25)],
                "ar_cr": [20 - i * 2 for i in range(25)],
                "ar_shift_minus_6": 2, "grain_scale_shift": 2, "overlap": True, "clip_restricted": True,
            }),
            ("fg12_422_cfl.obu", 1, 0, False, 2, "yuv422p12le", {
                "apply": True, "seed": 0x5678, "y_pts": [(10, 80), (150, 180), (240, 40)],
                "cfl": True, "scaling_minus_8": 0, "ar_lag": 2,
                "ar_y": [5, -3, 2, -4, 7, 1, -2, 6, -5, 3, -1, 8],
                "ar_cb": [2, -1, 3, -2, 4, 0, -3, 1, 2, -4, 5, -1, 9],
                "ar_cr": [-2, 1, -3, 2, -4, 0, 3, -1, -2, 4, -5, 1, -7],
                "ar_shift_minus_6": 1, "grain_scale_shift": 0, "overlap": True, "clip_restricted": False,
            }),
            ("fg12_422_numy0.obu", 1, 0, False, 2, "yuv422p12le", {
                "apply": True, "seed": 0x3344, "y_pts": [],
                "cb_pts": [(0, 120), (255, 120)], "cr_pts": [(0, 90), (255, 90)],
                "scaling_minus_8": 0, "ar_lag": 1,
                "ar_cb": [4, -3, 2, 6], "ar_cr": [-4, 3, -2, 5],
                "ar_shift_minus_6": 1, "grain_scale_shift": 0, "overlap": True, "clip_restricted": True,
            }),
            ("fg12_444_lag1_noov.obu", 0, 0, False, 2, "yuv444p12le", {
                "apply": True, "seed": 0x9ABC, "y_pts": [(0, 140), (255, 140)],
                "cb_pts": [(0, 100), (255, 100)], "cr_pts": [(0, 110), (255, 110)],
                "scaling_minus_8": 3, "ar_lag": 1,
                "ar_y": [10, -8, 6, 4], "ar_cb": [3, -2, 1, 5, -7], "ar_cr": [-3, 2, -1, -5, 7],
                "ar_shift_minus_6": 0, "grain_scale_shift": 3, "overlap": False, "clip_restricted": True,
            }),
            ("fg12_mono_lag0.obu", 1, 1, True, 2, "gray12le", {
                "apply": True, "seed": 0xDEF1, "y_pts": [(0, 200), (128, 80), (255, 160)],
                "scaling_minus_8": 2, "ar_lag": 0, "ar_shift_minus_6": 3, "grain_scale_shift": 1,
                "overlap": True, "clip_restricted": True,
            }),
            ("fg12_rgb_clip.obu", 0, 0, False, 0, "gbrp12le", {
                "apply": True, "seed": 0x7777, "y_pts": [(0, 250), (255, 250)],
                "cb_pts": [(0, 250), (255, 250)], "cr_pts": [(0, 250), (255, 250)],
                "scaling_minus_8": 0, "ar_lag": 0, "ar_cb": [0], "ar_cr": [0],
                "ar_shift_minus_6": 0, "grain_scale_shift": 0, "overlap": True, "clip_restricted": True,
            }),
        ]:
            s = enc_seq(70, 70, profile=2, bd=12, sx=sx, sy=sy, mono=mono, grain=True, matrix=matrix)
            fh = enc_fh(70, 70, mono=mono, sx=sx, sy=sy, base_q=0, grain_present=True, grain=g)
            t = enc_intra_tile(70, 70, base_q=0, mono=mono, sx=sx, sy=sy, split_all=False)
            check_exact(cli, td, label, obu(2, b"") + s + obu(6, fh + t), "av1-main12", pf)

        # Film grain update_grain=0 slot reuse + clean reference verification + show_existing_frame
        sg = enc_seq(64, 64, profile=2, bd=12, sx=1, sy=1, grain=True)
        g0 = {"apply": True, "seed": 0x1111, "y_pts": [(0, 255), (255, 255)],
              "cb_pts": [(0, 200), (255, 200)], "cr_pts": [(0, 200), (255, 200)],
              "scaling_minus_8": 0, "ar_lag": 1,
              "ar_y": [10, -5, 4, 2], "ar_cb": [3, -2, 1, 4, -5], "ar_cr": [-3, 2, -1, 4, 5],
              "ar_shift_minus_6": 1, "grain_scale_shift": 0, "overlap": True, "clip_restricted": True}
        tz = enc_intra_tile(64, 64, base_q=0, split_all=False)
        reuse_stream = (obu(2, b"") + sg
                        + obu(6, enc_fh(64, 64, base_q=0, refresh=0x01, hint=0, grain_present=True, grain=g0) + tz)
                        + obu(6, enc_fh(64, 64, inter=True, base_q=0, refresh=0x02, primary=0, hint=1,
                                        grain_present=True, grain={"apply": False}) + enc_inter_64x64())
                        + obu(6, enc_fh(64, 64, inter=True, base_q=0, refresh=0x04, primary=0, hint=2,
                                        grain_present=True, grain={"apply": True, "seed": 0x2222, "update": False, "ref_idx": 0}) + enc_inter_64x64())
                        + obu(3, bytes([0xA8])))
        check_exact(cli, td, "fg12_reuse_clean_ref_sef.obu", reuse_stream, "av1-main12", "yuv420p12le")

        # 6. Negative, depth-mismatch, 4:2:2 still-guard, truncation, and budget tests
        sentinel = td / "out.raw"
        for cmd in ("av1-video", "av1-main10", "av1-depth8", "av1-depth10", "av1-depth9"):
            sentinel.write_bytes(b"retain")
            res, out = run_cli(cli, td, "still12.obu", pkts[0], cmd)
            assert res.returncode == 1 and out.read_bytes() == b"retain", (cmd, res.returncode, res.stderr)

        for bd, cmd, want in [(8, "av1-still", 1), (10, "av1-still10", 1), (12, "av1-still12", 0)]:
            s422 = enc_seq(16, 16, profile=2, bd=bd, sx=1, sy=0)
            f422 = enc_fh(16, 16, sx=1, sy=0, base_q=0)
            t422 = enc_intra_tile(16, 16, sx=1, sy=0, base_q=0, split_all=False)
            sentinel.write_bytes(b"retain")
            res, out = run_cli(cli, td, f"s422_{bd}.obu", obu(2, b"") + s422 + obu(6, f422 + t422), cmd)
            assert res.returncode == want, (cmd, bd, res.returncode, res.stderr)
            if want == 0:
                assert "sub=3" in res.stderr, res.stderr
            else:
                assert out.read_bytes() == b"retain"

        for bad_name, bad_payload in [
            ("trunc.obu", pkts[0][:-1]),
            ("nonmono_y.obu", obu(2, b"") + sg + obu(6, enc_fh(64, 64, grain_present=True, grain={"apply": True, "seed": 1, "y_pts": [(50, 10), (50, 20)]}) + tz)),
            ("nonmono_cb.obu", obu(2, b"") + sg + obu(6, enc_fh(64, 64, grain_present=True, grain={"apply": True, "seed": 1, "y_pts": [(50, 10)], "cb_pts": [(80, 10), (40, 20)], "cr_pts": [(10, 10)]}) + tz)),
            ("num_y_15.obu", obu(2, b"") + sg + obu(6, enc_fh(64, 64, grain_present=True, grain={"apply": True, "seed": 1, "y_pts": [(i * 10, 10) for i in range(15)]}) + tz)),
            ("420_cb_only.obu", obu(2, b"") + sg + obu(6, enc_fh(64, 64, grain_present=True, grain={"apply": True, "seed": 1, "y_pts": [(10, 10)], "cb_pts": [(10, 10)], "cr_pts": []}) + tz)),
            ("bad_fg_ref.obu", obu(2, b"") + sg
             + obu(6, enc_fh(64, 64, refresh=0xFF, grain_present=True, grain={"apply": True, "seed": 1, "y_pts": [(10, 10)]}) + tz)
             + obu(6, enc_fh(64, 64, inter=True, primary=0, refs=(0, 0, 0, 0, 0, 0, 0), grain_present=True, grain={"apply": True, "seed": 2, "update": False, "ref_idx": 5}) + enc_inter_64x64())),
        ]:
            sentinel.write_bytes(b"retain")
            res, out = run_cli(cli, td, bad_name, bad_payload, "av1-main12")
            assert res.returncode == 1 and out.read_bytes() == b"retain", (bad_name, res.returncode, res.stderr)

        # Superres max_output_bytes guard uses upscaled width (96x64*4=24576), not coded width (64x64*4=16384)
        ssr8 = enc_seq(96, 64, profile=0, bd=8, sx=1, sy=1, superres=True)
        psr8 = obu(2, b"") + ssr8 + obu(6, enc_fh(96, 64, sr_present=True, sr_denom=12, base_q=0) + enc_intra_tile(64, 64, base_q=0, up_w=96, sr_denom=12, split_all=False))
        res_ok, _ = run_cli(cli, td, "sr8_lim.obu", psr8, "av1-video", ("24576",))
        assert res_ok.returncode == 0, res_ok.stderr
        sentinel.write_bytes(b"retain")
        res_no, out_no = run_cli(cli, td, "sr8_lim.obu", psr8, "av1-video", ("24575",))
        assert res_no.returncode == 1 and out_no.read_bytes() == b"retain", (res_no.returncode, res_no.stderr)
        print("PASS all negative, guard, truncation, and budget checks")


if __name__ == "__main__":
    test_all(str(Path(sys.argv[1]).resolve()))
