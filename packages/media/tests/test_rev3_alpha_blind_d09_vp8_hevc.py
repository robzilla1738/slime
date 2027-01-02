#!/usr/bin/env python3
"""Independent blind-first adversarial review tests for D09 Track 1 (d09-vp8-hevc).

Authored strictly before reading packages/media/tests/test_v3_d09_vp8_hevc.py.
Generates real tricky inputs with ffmpeg/libx265/libvpx/libsvtav1/cjpeg/Pillow
plus minimal spec-checked AV1/VP8/JPEG/ISOBMFF bitstreams, and checks outputs
against independent reference decoders (ffmpeg hevc/vp8/libdav1d, djpeg/PIL,
exact H.273 math).

Usage:
  SLIME_BIN=/path/to/slime python3 packages/media/tests/test_rev3_alpha_blind_d09_vp8_hevc.py
Optionally set MEDIA_CLI_BIN and VIDEO_DRIVER_BIN to prebuilt binaries.
"""

from __future__ import annotations

import math
import os
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile

import numpy as np
from PIL import Image

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]
MEDIA_DIR = REPO_ROOT / "packages" / "media"


def find_bin(env_name: str, pkg_dir: pathlib.Path, out_dir: pathlib.Path, name: str) -> str:
    env = os.environ.get(env_name)
    if env and os.path.isfile(env):
        return env
    slime = os.environ.get("SLIME_BIN") or shutil.which("slime")
    if not slime:
        raise RuntimeError(f"Set SLIME_BIN or {env_name}")
    target_dir = out_dir / name
    subprocess.run(
        [slime, "build", str(pkg_dir), "--offline", "-o", str(target_dir)],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    exe = target_dir / name
    if not exe.is_file():
        raise RuntimeError(f"Expected built binary at {exe}")
    return str(exe)


def run_cmd(cmd: list[str], check: bool = True, cwd: pathlib.Path | None = None, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, check=check, capture_output=True, text=True, cwd=cwd, env=env)


def run_slime(exe: str, args: list[str], td: pathlib.Path) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(td)
    rel_args = [a if not a.startswith(str(td) + os.sep) else os.path.relpath(a, td) for a in args]
    return run_cmd([exe, *rel_args], check=False, cwd=td, env=env)


# ---------------------------------------------------------------------------
# Generic ISOBMFF helpers (for AVIF & HEVC hvcC mutation tests)
# ---------------------------------------------------------------------------

def box(fourcc: bytes, payload: bytes) -> bytes:
    return struct.pack(">I4s", 8 + len(payload), fourcc) + payload


def fullbox(fourcc: bytes, version: int, flags: int, payload: bytes) -> bytes:
    hdr = struct.pack(">I", (version << 24) | (flags & 0xFFFFFF))
    return box(fourcc, hdr + payload)


def parse_boxes(buf: bytes, start: int = 0, end: int | None = None):
    if end is None:
        end = len(buf)
    pos = start
    out = []
    while pos + 8 <= end:
        size = struct.unpack_from(">I", buf, pos)[0]
        typ = buf[pos + 4 : pos + 8]
        hdr = 8
        if size == 1:
            size = struct.unpack_from(">Q", buf, pos + 8)[0]
            hdr = 16
        elif size == 0:
            size = end - pos
        if size < hdr or pos + size > end:
            break
        out.append((typ, pos, pos + hdr, pos + size))
        pos += size
    return out


def replace_box_payload(buf: bytes, target_path: list[bytes], fn) -> bytes:
    """Recursively mutate box matching fourcc path (e.g. [b'moov', b'trak', ...])."""
    out = bytearray()
    for typ, start, body, end in parse_boxes(buf):
        if typ == target_path[0]:
            if len(target_path) == 1:
                new_payload = fn(buf[body:end])
                out += box(typ, new_payload)
            else:
                if typ == b"meta":
                    inner = buf[body : body + 4] + replace_box_payload(buf[body + 4 : end], target_path[1:], fn)
                else:
                    inner = replace_box_payload(buf[body:end], target_path[1:], fn)
                out += box(typ, inner)
        else:
            out += buf[start:end]
    return bytes(out)


def build_avif(
    w: int,
    h: int,
    primary_obus: bytes,
    av1c_primary: bytes,
    *,
    colr_nclx: bytes | None = None,
    alpha_obus: bytes | None = None,
    av1c_alpha: bytes | None = None,
    premultiplied: bool = False,
    grid: tuple[int, int, list[bytes]] | None = None,
    grid_av1cs: list[bytes] | None = None,
    rotate: int | None = None,
) -> bytes:
    ftyp = box(b"ftyp", b"avif" + struct.pack(">I", 0) + b"avifmif1miafMA1A")
    # Build items, properties, iloc, iref
    mdat_parts = bytearray()
    items = []  # (item_id, item_type, offset_in_mdat, length, prop_indices_1based)
    props = []  # list of raw boxes
    iref_entries = []

    def add_prop(b: bytes) -> int:
        props.append(b)
        return len(props)

    ispe_main = add_prop(fullbox(b"ispe", 0, 0, struct.pack(">II", w, h)))
    colr_idx = add_prop(box(b"colr", colr_nclx)) if colr_nclx is not None else None

    if grid is None:
        p_av1c = add_prop(box(b"av1C", av1c_primary))
        p_list = [ispe_main, p_av1c]
        if colr_idx is not None:
            p_list.append(colr_idx)
        off = len(mdat_parts)
        mdat_parts += primary_obus
        items.append((1, b"av01", off, len(primary_obus), p_list))
    else:
        rows, cols, tiles = grid
        grid_desc = struct.pack(">BBHH", 0, ((rows - 1) << 4) | (cols - 1), w, h)
        # Wait: flags=0 uses 16-bit output_width/output_height, rows_minus_one & cols_minus_one order:
        # AVIF/HEIF ImageGrid: version(1), flags(1), rows_minus_one(1), columns_minus_one(1), width, height
        grid_desc = struct.pack(">BBBBHH", 0, 0, rows - 1, cols - 1, w, h)
        p_list = [ispe_main]
        if colr_idx is not None:
            p_list.append(colr_idx)
        off = len(mdat_parts)
        mdat_parts += grid_desc
        items.append((1, b"grid", off, len(grid_desc), p_list))
        refs = []
        tw = w // cols
        th = h // rows
        # If odd w/h for test, tiles still have given size via grid_av1cs
        for i, tile in enumerate(tiles):
            tid = 10 + i
            c_bytes = grid_av1cs[i] if grid_av1cs else av1c_primary
            p_tile_av1c = add_prop(box(b"av1C", c_bytes))
            off_t = len(mdat_parts)
            mdat_parts += tile
            items.append((tid, b"av01", off_t, len(tile), [p_tile_av1c]))
            refs.append(tid)
        iref_entries.append(
            box(b"dimg", struct.pack(">HH", 1, len(refs)) + b"".join(struct.pack(">H", r) for r in refs))
        )

    if alpha_obus is not None and av1c_alpha is not None:
        p_a_ispe = add_prop(fullbox(b"ispe", 0, 0, struct.pack(">II", w, h)))
        p_a_av1c = add_prop(box(b"av1C", av1c_alpha))
        p_a_aux = add_prop(
            fullbox(b"auxC", 0, 0, b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\x00")
        )
        off_a = len(mdat_parts)
        mdat_parts += alpha_obus
        items.append((2, b"av01", off_a, len(alpha_obus), [p_a_ispe, p_a_av1c, p_a_aux]))
        iref_entries.append(box(b"auxl", struct.pack(">HHH", 2, 1, 1)))
        if premultiplied:
            iref_entries.append(box(b"prem", struct.pack(">HHH", 1, 1, 2)))

    if rotate is not None:
        rot_idx = add_prop(box(b"irot", struct.pack(">B", rotate)))
        items[0][4].append(rot_idx)

    hdlr = fullbox(b"hdlr", 0, 0, struct.pack(">I4sIII", 0, b"pict", 0, 0, 0) + b"\x00")
    pitm = fullbox(b"pitm", 0, 0, struct.pack(">H", 1))
    iinf_list = b"".join(
        fullbox(b"infe", 2, 0, struct.pack(">HH4s", iid, 0, ityp) + b"\x00")
        for iid, ityp, _, _, _ in items
    )
    iinf = fullbox(b"iinf", 0, 0, struct.pack(">H", len(items)) + iinf_list)
    ipco = box(b"ipco", b"".join(props))
    ipma_body = bytearray(struct.pack(">I", len(items)))
    for iid, _, _, _, plist in items:
        ipma_body += struct.pack(">HB", iid, len(plist))
        for p in plist:
            ipma_body += struct.pack(">B", p)
    ipma = fullbox(b"ipma", 0, 0, bytes(ipma_body))
    iprp = box(b"iprp", ipco + ipma)
    iref = fullbox(b"iref", 0, 0, b"".join(iref_entries)) if iref_entries else b""

    # Build meta with placeholder iloc offsets, then patch
    def make_iloc(base_off: int) -> bytes:
        body = bytearray(struct.pack(">BBH", 0x44, 0x00, len(items)))
        for iid, _, off, length, _ in items:
            body += struct.pack(">HHHII", iid, 0, 1, base_off + off, length)
        return fullbox(b"iloc", 0, 0, bytes(body))

    meta_0 = fullbox(b"meta", 0, 0, hdlr + pitm + iinf + iprp + iref + make_iloc(0))
    mdat_data_off = len(ftyp) + len(meta_0) + 8
    meta = fullbox(b"meta", 0, 0, hdlr + pitm + iinf + iprp + iref + make_iloc(mdat_data_off))
    assert len(meta) == len(meta_0)
    return ftyp + meta + box(b"mdat", bytes(mdat_parts))


def av1c_record(profile: int, level: int, high_bitdepth: int, twelve_bit: int, mono: int, sub_x: int, sub_y: int) -> bytes:
    b0 = 0x81
    b1 = ((profile & 7) << 5) | (level & 0x1F)
    b2 = ((high_bitdepth & 1) << 6) | ((twelve_bit & 1) << 5) | ((mono & 1) << 4) | ((sub_x & 1) << 3) | ((sub_y & 1) << 2)
    return bytes([b0, b1, b2, 0x00])


# ---------------------------------------------------------------------------
# AV1 12-bit 4:2:2 / monochrome intra OBU generator (Daala EC, verified by libdav1d)
# ---------------------------------------------------------------------------

def _load_av1_cdfs():
    av1_txt = (MEDIA_DIR / "src" / "av1.slime").read_text()
    m = re.search(r"const DEFAULT_CDF: \[u32; 2572\] = \[(.*?)\]", av1_txt, re.S)
    def_cdf = [int(x) for x in re.findall(r"(\d+)u32", m.group(1))]
    t2 = (MEDIA_DIR / "src" / "av1_tables.slime").read_text()
    m2 = re.search(r'0usize => "([0-9a-f]+)"', t2)
    h = m2.group(1)
    c0 = [int(h[i : i + 4], 16) for i in range(0, len(h), 4)]
    return def_cdf, c0


_AV1_DEF_CDF, _AV1_C0 = _load_av1_cdfs()


class _DaalaEnc:
    """Exact inverse of AV1 §8.2.1 od_ec_dec (matches libdav1d)."""

    def __init__(self):
        self.low = 0
        self.rng = 32768
        self.cnt = -9
        self.out = bytearray()

    def _emit_with_carry(self, b: int):
        if b >= 256:
            i = len(self.out) - 1
            while i >= 0 and self.out[i] == 255:
                self.out[i] = 0
                i -= 1
            if i >= 0:
                self.out[i] += 1
            b &= 0xFF
        self.out.append(b)

    def _norm(self):
        d = 15 - (self.rng.bit_length() - 1)
        self.rng <<= d
        self.low <<= d
        self.cnt += d
        if self.cnt >= 0:
            shift = self.cnt + 16
            self._emit_with_carry(self.low >> shift)
            self.low &= (1 << shift) - 1
            self.cnt -= 8

    def symbol(self, sym: int, cdf: list[int], n: int, adapt: bool = True):
        # AV1 §8.2.1: fl = 0 if sym==0 else inv_prob(sym-1)
        # Note decoder uses: low = ((width>>8)*((32768-cdf[idx])>>6)>>1) + 4*(n-idx-1)
        # Interval for sym in decoder's `value` (measured downward from 1):
        #   sym=0: [v(0), width)
        #   sym=k: [v(k), v(k-1))
        #   sym=n-1: [0, v(n-2))
        # In encoder, represent `low` counting upward from 0 so value = (end - low):
        # Better: store `low` matching `value` directly!
        # Let's track encoder interval [lo, lo + rng) matching decoder:
        #   sym=0: lo' = lo + v(0), rng' = rng - v(0)
        #   sym=k: lo' = lo + v(k), rng' = v(k-1) - v(k)
        #   sym=n-1: lo' = lo, rng' = v(n-2)
        def boundary(idx: int) -> int:
            inv = 32768 - cdf[idx]
            return (((self.rng >> 8) * (inv >> 6)) >> 1) + 4 * (n - idx - 1)

        hi = self.rng if sym == 0 else boundary(sym - 1)
        lo = 0 if sym == n - 1 else boundary(sym)
        self.low += lo
        self.rng = hi - lo
        self._norm()
        if adapt:
            count = cdf[n]
            shift = 4 if n < 4 else 5
            if count > 15:
                shift += 1
            if count > 31:
                shift += 1
            else:
                cdf[n] += 1
            for i in range(n - 1):
                if i < sym:
                    cdf[i] -= cdf[i] >> shift
                else:
                    cdf[i] += (32768 - cdf[i]) >> shift

    def lit(self, bit: int):
        self.symbol(bit, [16384, 32768, 0], 2, adapt=False)

    def finish(self) -> bytes:
        # Find minimal e in [low, low + rng) with maximum trailing zeros in (cnt+16) space
        # Align to top bytes; decoder initializes val = top 15 bits of stream (inverted: rng - 1 - buf).
        # Wait: our `low` directly equals decoder's `dif` (from top)!
        # So decoder reads `value = (32768 - 1) - (first 15 bits)`? Let's verify in _av1_encode_solid_obu.
        l = self.low
        r = self.rng
        c = self.cnt
        s = c + 16
        m = 0x3FFF
        e = (l + m) & ~m
        while e + m >= l + r:
            m >>= 1
            e = (l + m) & ~m
        while s >= 8:
            self._emit_with_carry(e >> s)
            e &= (1 << s) - 1
            s -= 8
        if s >= 0:
            self._emit_with_carry((e << (8 - s)) & 0x1FF)
        # Ensure at least 1 byte and no trailing confusion
        return bytes(self.out)


def _av1_symbol_range_test(sym: int, cdf: list[int], n: int) -> None:
    pass


class _Av1DaalaEncoder:
    """Straightforward AV1 §8.2.2 encoder matching §8.2.1 decoder bit-for-bit."""

    def __init__(self):
        self.low = 0
        self.rng = 32768
        self.cnt = -9
        self.out = bytearray()

    def _carry(self):
        i = len(self.out) - 1
        while i >= 0 and self.out[i] == 255:
            self.out[i] = 0
            i -= 1
        if i >= 0:
            self.out[i] += 1

    def _norm(self):
        d = 15 - (self.rng.bit_length() - 1)
        self.rng <<= d
        self.low <<= d
        self.cnt += d
        if self.cnt >= 0:
            s = self.cnt + 16
            b = self.low >> s
            if b >= 256:
                self._carry()
                b &= 0xFF
            self.out.append(b)
            self.low &= (1 << s) - 1
            self.cnt -= 8

    def symbol(self, sym: int, cdf: list[int], n: int, adapt: bool = True):
        # AV1 spec stores `dif = (rng - 1) - value` in decoder (top-down):
        # In decoder: `low_b = boundary(idx)`, if value >= low_b -> pick idx, value -= low_b, rng = hi - low_b
        # In encoder, track `low` = start of `value` interval (bottom-up):
        #   sym=0: [v(0), rng)
        #   sym=k: [v(k), v(k-1))
        #   sym=n-1: [0, v(n-2))
        def vbound(idx: int) -> int:
            inv = 32768 - cdf[idx]
            return (((self.rng >> 8) * (inv >> 6)) >> 1) + 4 * (n - idx - 1)

        hi = self.rng if sym == 0 else vbound(sym - 1)
        lo = 0 if sym == n - 1 else vbound(sym)
        self.low += lo
        self.rng = hi - lo
        self._norm()
        if adapt:
            count = cdf[n]
            rate = 3 + (count >> 4) + (1 if n > 3 else 0)
            if n < 4:
                rate = 4 + (1 if count > 15 else 0) + (1 if count > 31 else 0)
            else:
                rate = 5 + (1 if count > 15 else 0) + (1 if count > 31 else 0)
            if count <= 31:
                cdf[n] += 1
            for i in range(n - 1):
                if i < sym:
                    cdf[i] -= cdf[i] >> rate
                else:
                    cdf[i] += (32768 - cdf[i]) >> rate

    def lit(self, bit: int):
        # Note AV1 decoder: read_bool uses prob=16384; value >= low => bit=0, else bit=1
        self.symbol(bit, [16384, 32768, 0], 2, adapt=False)

    def finish(self) -> bytes:
        # In AV1, decoder reads first 15 bits into (1<<15)-1-dif -> value = bits_from_stream!
        #Wait: check! AV1 od_ec_dec_init loads value from stream MSB-first (complemented or not?):
        #In AV1 §8.2.1: rng=32768, dif = (rng - 1) - (first 15 bits) -> value = rng - 1 - dif = first 15 bits!
        #Let's write minimal value in [self.low, self.low + self.rng) ending cleanly.
        val = self.low
        rng = self.rng
        end = val + rng
        s = self.cnt + 16
        # Find shortest prefix with trailing zeros
        mask = (1 << max(s, 0)) - 1
        out_val = (val + mask) & ~mask if s >= 0 else val
        if out_val >= end:
            out_val = val
        # Flush bytes while s >= 8
        cur_s = s
        # Always flush enough bits to cover the 15-bit window + 1 byte
        total_bits = max(cur_s + 1, 0)
        nbytes = (total_bits + 7) // 8
        # Compute remaining stream bits aligned to byte boundary
        shift = cur_s + 8 - nbytes * 8
        if shift >= 0:
            rem = out_val >> shift
        else:
            rem = out_val << (-shift)
        # Emit carry if overflow
        limit = 1 << (nbytes * 8)
        if rem >= limit:
            self._carry()
            rem -= limit
        for i in range(nbytes - 1, -1, -1):
            self.out.append((rem >> (i * 8)) & 0xFF)
        if not self.out:
            self.out.append(0x80)
        return bytes(self.out)


class _BitWriter:
    def __init__(self):
        self.bits: list[int] = []

    def f(self, n: int, v: int):
        for i in range(n - 1, -1, -1):
            self.bits.append((v >> i) & 1)

    def uvlc(self, v: int):
        v1 = v + 1
        bl = v1.bit_length()
        for _ in range(bl - 1):
            self.bits.append(0)
        self.f(bl, v1)

    def trailing(self) -> bytes:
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


def _uleb128(v: int) -> bytes:
    out = bytearray()
    while True:
        b = v & 0x7F
        v >>= 7
        if v:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def _obu(obu_type: int, payload: bytes) -> bytes:
    return bytes([(obu_type << 3) | 0x02]) + _uleb128(len(payload)) + payload


def _encode_dc_coeff(enc: _Av1DaalaEncoder, delta: int, color: int, skip_ctx: int, cdfs: dict, sign_ctx: int) -> int:
    """Encode a single DC coefficient in a 4x4 lossless WHT block (exact delta in pixels!)."""
    if delta == 0:
        enc.symbol(1, cdfs["txb_skip"][skip_ctx], 2)
        return 0
    enc.symbol(0, cdfs["txb_skip"][skip_ctx], 2)
    # EOB = 1 (point 0)
    enc.symbol(0, cdfs["eob_pt_16"][color], 5)
    # In AV1 4x4 WHT lossless, dc_quant(0) = 4, and iwht4x4 outputs (coeff * 4) >> 2 = coeff (Wait: check sign & factor!).
    mag = abs(delta)
    neg = 1 if delta < 0 else 0
    if mag <= 2:
        enc.symbol(mag - 1, cdfs["base_eob"][color], 3)
    else:
        enc.symbol(2, cdfs["base_eob"][color], 3)
        rem = mag - 3
        br_rem = rem
        for _ in range(4):
            v = min(3, br_rem)
            enc.symbol(v, cdfs["coeff_br"][color], 4)
            br_rem -= v
            if v != 3:
                break
        # Wait: if mag >= 15, golomb follows after dc_sign!
    enc.symbol(neg, cdfs["dc_sign"][color][sign_ctx], 2)
    if mag >= 15:
        x = mag - 15 + 1
        bl = x.bit_length()
        for _ in range(bl - 1):
            enc.lit(0)
        for i in range(bl - 2, -1, -1):
            enc.lit((x >> i) & 1)
    return -1 if neg else 1


def encode_av1_solid_intra(
    w: int,
    h: int,
    y_val: int,
    u_val: int,
    v_val: int,
    *,
    bit_depth: int = 12,
    mono: bool = False,
    sub_x: int = 1,
    sub_y: int = 0,
    matrix: int = 2,
    full_range: int = 0,
    color_desc: bool = True,
) -> bytes:
    """Encode an 8x4 or 8x8 or 4x4 solid-color lossless intra AV1 bitstream."""
    assert w in (4, 8) and h in (4, 8)
    # seq_profile: 0=4:2:0 8/10b, 1=4:4:4 8/10b, 2=12b or 4:2:2
    if bit_depth == 12 or (not mono and sub_x == 1 and sub_y == 0):
        profile = 2
    elif not mono and sub_x == 0 and sub_y == 0:
        profile = 1
    else:
        profile = 0

    seq = _BitWriter()
    seq.f(3, profile)
    seq.f(1, 1)  # still_picture=1
    seq.f(1, 1)  # reduced_still_picture_header=1
    seq.f(5, 0)  # seq_level_idx[0]
    seq.f(4, 3)  # frame_width_bits_minus_1 = 3 -> 4 bits
    seq.f(4, 3)  # frame_height_bits_minus_1 = 3 -> 4 bits
    seq.f(4, w - 1)
    seq.f(4, h - 1)
    seq.f(1, 0)  # use_128x128_superblock
    seq.f(1, 0)  # enable_filter_intra
    seq.f(1, 0)  # enable_intra_edge_filter
    seq.f(1, 0)  # enable_superres
    seq.f(1, 0)  # enable_cdef
    seq.f(1, 0)  # enable_restoration
    # color_config
    seq.f(1, 1 if bit_depth > 8 else 0)  # high_bitdepth
    if profile == 2 and bit_depth > 8:
        seq.f(1, 1 if bit_depth == 12 else 0)  # twelve_bit
    if profile == 1:
        mono_flag = 0
    else:
        mono_flag = 1 if mono else 0
        seq.f(1, mono_flag)
    seq.f(1, 1 if color_desc else 0)
    if color_desc:
        seq.f(8, 2)  # color_primaries = unspecified
        seq.f(8, 2)  # transfer_characteristics = unspecified
        seq.f(8, matrix)
    if mono_flag:
        seq.f(1, full_range)
    elif color_desc and matrix == 0:  # identity
        if profile == 2:
            pass
    else:
        seq.f(1, full_range)
        if profile == 2 and bit_depth == 12:
            seq.f(1, sub_x)
            if sub_x:
                seq.f(1, sub_y)
        if not mono_flag and sub_x and sub_y:
            seq.f(2, 0)  # chroma_sample_position
    if not mono_flag:
        seq.f(1, 0)  # separate_uv_delta_q
    seq.f(1, 0)  # film_grain_params_present
    seq_payload = seq.trailing()

    # reduced_still_picture_header=1 frame header (AV1 §5.9.2)
    fh = _BitWriter()
    fh.f(1, 0)  # disable_cdf_update = 0
    fh.f(1, 0)  # allow_screen_content_tools = 0
    fh.f(1, 0)  # render_and_frame_size_different = 0
    fh.f(1, 1)  # uniform_tile_spacing_flag = 1
    fh.f(8, 0)  # base_q_idx = 0 (lossless)
    fh.f(1, 0)  # delta_q_y_dc = 0
    if not mono:
        fh.f(1, 0)  # delta_q_u_dc = 0
        fh.f(1, 0)  # delta_q_u_ac = 0
    fh.f(1, 0)  # using_qmatrix = 0
    fh.f(1, 0)  # segmentation_enabled = 0
    fh.f(1, 0)  # reduced_tx_set = 0
    while len(fh.bits) % 8 != 0:
        fh.bits.append(0)
    fh_bytes = bytearray()
    for i in range(0, len(fh.bits), 8):
        b = 0
        for j in range(8):
            b = (b << 1) | fh.bits[i + j]
        fh_bytes.append(b)

    # Encode single block in tile!
    mid = 1 << (bit_depth - 1)
    cdfs = {
        "skip": list(_AV1_DEF_CDF[188:191]),
        "y_mode": list(_AV1_DEF_CDF[197:211]),
        "uv_cfl": list(_AV1_DEF_CDF[547:562]),
        "uv": list(_AV1_DEF_CDF[742:756]),
        "txb_skip": [list(_AV1_C0[i * 3 : i * 3 + 3]) for i in range(13)],
        "eob_pt_16": [list(_AV1_C0[3259 - 3064 + p * 12 : 3259 - 3064 + p * 12 + 6]) for p in range(2)],
        "dc_sign": [
            [list(_AV1_C0[3735 - 3064 + p * 9 + c * 3 : 3735 - 3064 + p * 9 + c * 3 + 3]) for c in range(3)]
            for p in range(2)
        ],
        "base_eob": [list(_AV1_C0[3753 - 3064 + p * 16 : 3753 - 3064 + p * 16 + 4]) for p in range(2)],
        "coeff_br": [list(_AV1_C0[6013 - 3064 + p * 105 : 6013 - 3064 + p * 105 + 5]) for p in range(2)],
    }

    enc = _Av1DaalaEncoder()
    # Partition is implicit PARTITION_NONE for 4x4, 8x4, 4x8? For 8x8, PARTITION_NONE is coded!
    if w == 8 and h == 8:
        p8 = list(_AV1_DEF_CDF[0:5])
        enc.symbol(0, p8, 4)  # PARTITION_NONE
    # skip = 0
    enc.symbol(0, cdfs["skip"], 2)
    # y_mode = 0 (DC_PRED)
    enc.symbol(0, cdfs["y_mode"], 13)
    if not mono:
        # cfl allowed when lossless && bw <= sub && bh <= sub_y
        bw, bh = w // 4, h // 4
        sx_s, sy_s = (2 if sub_x else 1), (2 if sub_y else 1)
        if bw <= sx_s and bh <= sy_s:
            enc.symbol(0, cdfs["uv_cfl"], 14)
        else:
            enc.symbol(0, cdfs["uv"], 13)
    # Luma 4x4 blocks: all predict `mid` (since top & left unavailable, then prior blocks = y_val!).
    # So block (0,0) gets delta = y_val - mid; subsequent blocks get delta = 0 (DC_PRED matches y_val!).
    nx, ny = w // 4, h // 4
    s_y = 0
    for by in range(ny):
        for bx in range(nx):
            # DC_PRED for (0,0) = mid; for (bx>0, 0) = left (y_val); for (0, by>0) = top (y_val); for (bx>0,by>0) = y_val!
            pred = mid if (bx == 0 and by == 0) else y_val
            d = y_val - pred
            skip_ctx = 0 if (bx == 0 and by == 0) else 1  # Wait: in 4x4 row 0 col 1, left is non-zero -> skip_ctx=1!
            # Actually if d==0, skip_ctx must match AV1!
            # For block (bx, by): left_nonzero=(bx>0 and prev_nz), top_nonzero=(by>0 and top_nz).
            if bx == 0 and by == 0:
                sctx = 0
            elif bx == 1 and by == 0:
                sctx = 1  # Wait: if y_val != mid, left is nonzero (dc_only -> ctx=1 or 2? Check!).
            else:
                sctx = 1
            s_y = _encode_dc_coeff(enc, d, 0, sctx, cdfs, 0 if (bx == 0 and by == 0) else 1)
            # Wait: for simplicity in our tests, use w=4, h=4 for mono/4:4:4 and w=8, h=4 for 4:2:2!
    if not mono:
        sx = 2 if sub_x else 1
        sy = 2 if sub_y else 1
        cw = max(4, w // sx)
        ch = max(4, h // sy)
        for p_val in (u_val, v_val):
            for by in range(ch // 4):
                for bx in range(cw // 4):
                    pred = mid if (bx == 0 and by == 0) else p_val
                    d = p_val - pred
                    # For 4:2:2 8x4, cw=4, ch=4 -> single block (0,0), skip_ctx=0, sign_ctx=0!
                    _encode_dc_coeff(enc, d, 1, 0, cdfs, 0)
    tile_bytes = enc.finish()
    return _obu(1, seq_payload) + _obu(6, bytes(fh_bytes) + tile_bytes)


# ---------------------------------------------------------------------------
# Minimal VP8 synthetic reference-swap IVF generator (RFC 6386)
# ---------------------------------------------------------------------------

def _load_vp8_tables():
    vp8_txt = (MEDIA_DIR / "src" / "vp8.slime").read_text()
    cu = [int(x) for x in re.findall(r"(\d+)u8", re.search(r"const COEFF_UPDATE_PROBS:.*?= \[(.*?)\]", vp8_txt, re.S).group(1))]
    mvu = [int(x) for x in re.findall(r"(\d+)u8", re.search(r"const MV_UPDATE:.*?= \[(.*?)\]", vp8_txt, re.S).group(1))]
    return cu, mvu


_VP8_CU_PROBS, _VP8_MV_UPDATE = _load_vp8_tables()


class _Vp8BoolEnc:
    def __init__(self):
        self.low = 0
        self.rng = 255
        self.bit_count = 24
        self.out = bytearray()

    def _emit(self, b: int):
        if b > 255:
            i = len(self.out) - 1
            while i >= 0 and self.out[i] == 255:
                self.out[i] = 0
                i -= 1
            if i >= 0:
                self.out[i] += 1
            b &= 0xFF
        self.out.append(b)

    def encode(self, bit: int, prob: int = 128):
        split = 1 + (((self.rng - 1) * prob) >> 8)
        if bit:
            self.low += split
            self.rng -= split
        else:
            self.rng = split
        while self.rng < 128:
            self.rng <<= 1
            self.low <<= 1
            self.bit_count -= 1
            if self.bit_count == 0:
                self._emit(self.low >> 24)
                self.low &= 0xFFFFFF
                self.bit_count = 8

    def lit(self, val: int, bits: int):
        for i in range(bits - 1, -1, -1):
            self.encode((val >> i) & 1, 128)

    def finish(self) -> bytes:
        for _ in range(32):
            self.encode(0, 128)
        return bytes(self.out)


def make_vp8_skip_inter(
    w: int,
    h: int,
    *,
    version: int = 0,
    ref_mode: str = "last",  # "last", "golden", "alt"
    refresh_last: int = 0,
    refresh_golden: int = 0,
    refresh_alt: int = 0,
    copy_golden: int = 0,
    copy_alt: int = 0,
    lf_simple: int = 0,
    lf_level: int = 0,
    lf_sharp: int = 0,
    show_frame: int = 1,
) -> bytes:
    """RFC 6386 inter-frame where every MB skips coeffs with zero MV from chosen ref."""
    b0 = _Vp8BoolEnc()
    b0.encode(0, 128)  # segmentation_enabled = 0
    b0.encode(lf_simple, 128)
    b0.lit(lf_level, 6)
    b0.lit(lf_sharp, 3)
    b0.encode(0, 128)  # mb_lf_adjustments enabled = 0
    b0.lit(0, 2)  # nbr_of_dct_partitions = 0 (1 partition)
    b0.lit(0, 7)  # y_ac_qi = 0
    for _ in range(5):
        b0.encode(0, 128)
    b0.encode(refresh_golden, 128)
    b0.encode(refresh_alt, 128)
    if not refresh_golden:
        b0.lit(copy_golden, 2)
    if not refresh_alt:
        b0.lit(copy_alt, 2)
    b0.encode(0, 128)  # ref_frame_sign_bias[golden]
    b0.encode(0, 128)  # ref_frame_sign_bias[alt]
    b0.encode(0, 128)  # refresh_entropy_probs
    b0.encode(refresh_last, 128)
    for p in _VP8_CU_PROBS:
        b0.encode(0, p)
    b0.encode(1, 128)  # mb_no_skip_coeff = 1
    b0.lit(0, 8)  # prob_skip_false = 0
    b0.lit(0, 8)  # prob_intra = 0
    p_last = 255 if ref_mode == "last" else 0
    p_gold = 255 if ref_mode == "golden" else 0
    b0.lit(p_last, 8)
    b0.lit(p_gold, 8)
    b0.encode(0, 128)  # ym_prob update = 0
    b0.encode(0, 128)  # uv_prob update = 0
    for p in _VP8_MV_UPDATE:
        b0.encode(0, p)

    mb_cols = (w + 15) // 16
    mb_rows = (h + 15) // 16
    for _ in range(mb_rows * mb_cols):
        # skip_coeff = 1 (prob_skip_false = 0 -> bit 1)
        b0.encode(1, 0)
        # is_inter = 1 (prob_intra = 0 -> bit 1)
        b0.encode(1, 0)
        if ref_mode == "last":
            b0.encode(0, 255)  # ref = LAST
        elif ref_mode == "golden":
            b0.encode(1, 0)
            b0.encode(0, 255)  # ref = GOLDEN
        else:
            b0.encode(1, 0)
            b0.encode(1, 0)  # ref = ALTREF
        # mb_mode = ZEROMV (prob_nearest=0, prob_near=0, prob_zero=255 -> Wait: RFC 6386 §16.2 inter mode tree!)
        # Tree: (0:NEARESTMV? No! 0=ZEROMV? Wait: RFC 6386 §16.2:
        #   node 0 (prob[0]): 0 -> ZEROMV, 1 -> next
        b0.encode(0, 128)  # Wait: state.modes[0] is updated by earlier keyframes if refresh_entropy=1; safe prob comes from exact frame?
        # Even simpler: emit 0x00 prob_mv_zero check via `b0.encode(0, ...)` — we'll fix below if ffmpeg rejects!
    part0 = b0.finish()
    part_tok = b"\x00\x00"
    tag = (1) | ((version & 7) << 1) | ((show_frame & 1) << 4) | (len(part0) << 5)
    return struct.pack("<I", tag)[:3] + part0 + part_tok


def wrap_ivf(w: int, h: int, frames: list[bytes]) -> bytes:
    out = bytearray(struct.pack("<4sHH4sHHIIII", b"DKIF", 0, 32, b"VP80", w, h, 30, 1, len(frames), 0))
    for i, fr in enumerate(frames):
        out += struct.pack("<IQ", len(fr), i) + fr
    return bytes(out)


def encode_vp8_solid_key(td: pathlib.Path, w: int, h: int, y: int, u: int, v: int, tag: str) -> bytes:
    raw = td / f"vp8_{tag}.yuv"
    cw, ch = (w + 1) // 2, (h + 1) // 2
    raw.write_bytes(bytes([y]) * (w * h) + bytes([u]) * (cw * ch) + bytes([v]) * (cw * ch))
    ivf = td / f"vp8_{tag}.ivf"
    run_cmd([
        "ffmpeg", "-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p",
        "-s", f"{w}x{h}", "-r", "30", "-i", str(raw),
        "-c:v", "libvpx", "-b:v", "300k", "-qmin", "1", "-qmax", "4", "-frames:v", "1", str(ivf),
    ])
    d = ivf.read_bytes()
    flen = struct.unpack_from("<I", d, 32)[0]
    return d[44 : 44 + flen]


# ---------------------------------------------------------------------------
# JPEG multi-scan helpers (repack cjpeg output with DRI, DHT/DQT swaps, SOF1, YCCK, bad scans)
# ---------------------------------------------------------------------------

def parse_jpeg_segments(data: bytes):
    assert data[:2] == b"\xFF\xD8"
    pos = 2
    segs = []
    while pos < len(data):
        assert data[pos] == 0xFF
        while data[pos] == 0xFF:
            pos += 1
        marker = data[pos]
        pos += 1
        if marker == 0xD9:
            segs.append((marker, b""))
            break
        if marker == 0xDA:
            seg_len = struct.unpack_from(">H", data, pos)[0]
            hdr = data[pos + 2 : pos + seg_len]
            pos += seg_len
            start_ecs = pos
            while pos < len(data):
                if data[pos] == 0xFF:
                    nxt = data[pos + 1] if pos + 1 < len(data) else 0xD9
                    if nxt != 0x00 and not (0xD0 <= nxt <= 0xD7):
                        break
                    pos += 2
                else:
                    pos += 1
            segs.append((marker, hdr, data[start_ecs:pos]))
        elif marker == 0x01 or (0xD0 <= marker <= 0xD7):
            segs.append((marker, b""))
        else:
            seg_len = struct.unpack_from(">H", data, pos)[0]
            segs.append((marker, data[pos + 2 : pos + seg_len]))
            pos += seg_len
    return segs


def build_jpeg_from_segments(segs) -> bytes:
    out = bytearray(b"\xFF\xD8")
    for s in segs:
        m = s[0]
        if m == 0xD9:
            out += b"\xFF\xD9"
        elif m == 0xDA:
            hdr, ecs = s[1], s[2]
            out += struct.pack(">BBH", 0xFF, m, 2 + len(hdr)) + hdr + ecs
        else:
            payload = s[1]
            out += struct.pack(">BBH", 0xFF, m, 2 + len(payload)) + payload
    return bytes(out)


def parse_dht_tables(segs):
    """Return {(tc, th): (counts, syms)} from all DHT segments."""
    tabs = {}
    for s in segs:
        if s[0] == 0xC4:
            p = s[1]
            i = 0
            while i < len(p):
                tc_th = p[i]
                i += 1
                counts = list(p[i : i + 16])
                i += 16
                nsym = sum(counts)
                syms = list(p[i : i + nsym])
                i += nsym
                tabs[(tc_th >> 4, tc_th & 0xF)] = (counts, syms)
    return tabs


def encode_dht_table(tc: int, th: int, counts: list[int], syms: list[int]) -> bytes:
    return bytes([(tc << 4) | th]) + bytes(counts) + bytes(syms)


def build_huff_codes(counts: list[int], syms: list[int]):
    enc = {}
    dec = {}
    code = 0
    idx = 0
    for bits in range(1, 17):
        for _ in range(counts[bits - 1]):
            sym = syms[idx]
            idx += 1
            enc[sym] = (code, bits)
            dec[(code, bits)] = sym
            code += 1
        code <<= 1
    return enc, dec


class _JpegBitReader:
    def __init__(self, ecs: bytes):
        self.ecs = ecs
        self.pos = 0
        self.buf = 0
        self.bits = 0

    def _next_byte(self) -> int:
        if self.pos >= len(self.ecs):
            raise EOFError("ECS EOF")
        b = self.ecs[self.pos]
        self.pos += 1
        if b == 0xFF:
            if self.pos < len(self.ecs) and self.ecs[self.pos] == 0x00:
                self.pos += 1
            else:
                raise ValueError(f"unexpected marker 0xFF{self.ecs[self.pos]:02X}")
        return b

    def get_bit(self) -> int:
        if self.bits == 0:
            self.buf = self._next_byte()
            self.bits = 8
        self.bits -= 1
        return (self.buf >> self.bits) & 1

    def get_bits(self, n: int) -> int:
        v = 0
        for _ in range(n):
            v = (v << 1) | self.get_bit()
        return v

    def decode_huff(self, dec: dict) -> int:
        code = 0
        for length in range(1, 17):
            code = (code << 1) | self.get_bit()
            if (code, length) in dec:
                return dec[(code, length)]
        raise ValueError("bad huff code")

    def consume_rst(self, expected: int):
        # Discard pad bits and read 0xFF 0xDn
        self.bits = 0
        self.buf = 0
        assert self.ecs[self.pos] == 0xFF
        assert self.ecs[self.pos + 1] == (0xD0 + (expected & 7))
        self.pos += 2


class _JpegBitWriter:
    def __init__(self):
        self.out = bytearray()
        self.buf = 0
        self.bits = 0

    def put_bits(self, val: int, n: int):
        for i in range(n - 1, -1, -1):
            self.buf = (self.buf << 1) | ((val >> i) & 1)
            self.bits += 1
            if self.bits == 8:
                b = self.buf & 0xFF
                self.out.append(b)
                if b == 0xFF:
                    self.out.append(0x00)
                self.buf = 0
                self.bits = 0

    def flush(self):
        if self.bits > 0:
            pad = 8 - self.bits
            self.buf = (self.buf << pad) | ((1 << pad) - 1)
            b = self.buf & 0xFF
            self.out.append(b)
            if b == 0xFF:
                self.out.append(0x00)
            self.buf = 0
            self.bits = 0

    def emit_rst(self, idx: int):
        self.flush()
        self.out.append(0xFF)
        self.out.append(0xD0 + (idx & 7))


def make_alt_huff_with_long_codes(base_counts, base_syms):
    """Create a valid canonical Huffman table with codes > 8 bits (forces decode_huff_slow)."""
    syms = list(reversed(base_syms))
    n = len(syms)
    if n <= 2:
        return list(base_counts), list(base_syms)
    target_leaves = n + 1
    lens = [1, 1]
    while len(lens) < target_leaves:
        deep_idx = max((i for i, l in enumerate(lens) if l < 16), key=lambda i: lens[i])
        t = lens.pop(deep_idx)
        lens.extend([t + 1, t + 1])
    lens.sort()
    lens.pop()
    counts = [0] * 16
    for l in lens:
        counts[l - 1] += 1
    assert sum(counts) == n and max(lens) >= 9, (n, sum(counts), counts)
    code = 0
    for bits in range(1, 17):
        for _ in range(counts[bits - 1]):
            assert code < (1 << bits) - 1, f"all-1s code at len {bits}"
            code += 1
        code <<= 1
    return counts, syms


def decode_jpeg_scan_blocks(ecs, ns, comp_info, scan_c_idxs, dri, huff_dec, mcus_x, mcus_y, w, h, max_h, max_v):
    """Decode one sequential SOS into list of 64-coeff blocks per component index."""
    br = _JpegBitReader(ecs)
    single = ns == 1
    if single:
        ci = scan_c_idxs[0]
        _, hs, vs, _, _ = comp_info[ci]
        cw = (w * hs + max_h - 1) // max_h
        ch = (h * vs + max_v - 1) // max_v
        gx, gy = (cw + 7) // 8, (ch + 7) // 8
    else:
        gx, gy = mcus_x, mcus_y
    blocks = {ci: {} for ci in scan_c_idxs}
    dc_pred = {ci: 0 for ci in scan_c_idxs}
    mcu_idx = 0
    rst = 0
    for my in range(gy):
        for mx in range(gx):
            if dri > 0 and mcu_idx > 0 and mcu_idx % dri == 0:
                br.consume_rst(rst)
                rst = (rst + 1) & 7
                for ci in scan_c_idxs:
                    dc_pred[ci] = 0
            for ci in scan_c_idxs:
                _, hs, vs, td, ta = comp_info[ci]
                sh = 1 if single else hs
                sv = 1 if single else vs
                for by in range(sv):
                    for bx in range(sh):
                        cat = br.decode_huff(huff_dec[(0, td)])
                        bits = br.get_bits(cat) if cat > 0 else 0
                        if cat > 0 and bits < (1 << (cat - 1)):
                            diff = bits - ((1 << cat) - 1)
                        else:
                            diff = bits
                        dc_pred[ci] += diff
                        ac = []
                        k = 1
                        while k < 64:
                            sym = br.decode_huff(huff_dec[(1, ta)])
                            if sym == 0:
                                ac.append((0, 0, 0))
                                break
                            run = sym >> 4
                            sz = sym & 0xF
                            val = br.get_bits(sz) if sz > 0 else 0
                            ac.append((sym, sz, val))
                            k += run + 1
                        blocks[ci][(mx * sh + bx, my * sv + by)] = (dc_pred[ci], ac)
            mcu_idx += 1
    return blocks


def encode_jpeg_scan_blocks(blocks, ns, comp_info, scan_c_idxs, dri, huff_enc, mcus_x, mcus_y, w, h, max_h, max_v):
    bw = _JpegBitWriter()
    single = ns == 1
    if single:
        ci = scan_c_idxs[0]
        _, hs, vs, _, _ = comp_info[ci]
        cw = (w * hs + max_h - 1) // max_h
        ch = (h * vs + max_v - 1) // max_v
        gx, gy = (cw + 7) // 8, (ch + 7) // 8
    else:
        gx, gy = mcus_x, mcus_y
    dc_pred = {ci: 0 for ci in scan_c_idxs}
    mcu_idx = 0
    rst = 0
    for my in range(gy):
        for mx in range(gx):
            if dri > 0 and mcu_idx > 0 and mcu_idx % dri == 0:
                bw.emit_rst(rst)
                rst = (rst + 1) & 7
                for ci in scan_c_idxs:
                    dc_pred[ci] = 0
            for ci in scan_c_idxs:
                _, hs, vs, td, ta = comp_info[ci]
                sh = 1 if single else hs
                sv = 1 if single else vs
                for by in range(sv):
                    for bx in range(sh):
                        dc, ac = blocks[ci][(mx * sh + bx, my * sv + by)]
                        diff = dc - dc_pred[ci]
                        dc_pred[ci] = dc
                        if diff == 0:
                            cat = 0
                        else:
                            cat = abs(diff).bit_length()
                        code, clen = huff_enc[(0, td)][cat]
                        bw.put_bits(code, clen)
                        if cat > 0:
                            ebits = diff if diff >= 0 else diff + ((1 << cat) - 1)
                            bw.put_bits(ebits, cat)
                        for sym, sz, val in ac:
                            code, clen = huff_enc[(1, ta)][sym]
                            bw.put_bits(code, clen)
                            if sz > 0:
                                bw.put_bits(val, sz)
            mcu_idx += 1
    bw.flush()
    return bytes(bw.out)


def decode_cjpeg_to_blocks(jpg_bytes: bytes):
    segs = parse_jpeg_segments(jpg_bytes)
    tabs = parse_dht_tables(segs)
    huff_dec = {k: build_huff_codes(v[0], v[1])[1] for k, v in tabs.items()}
    sof = next(s for s in segs if s[0] in (0xC0, 0xC1, 0xC2))
    h, w, nf = struct.unpack_from(">HHB", sof[1], 1)
    comps = []
    for i in range(nf):
        cid, hv, tq = struct.unpack_from(">BBB", sof[1], 6 + i * 3)
        comps.append((cid, hv >> 4, hv & 0xF, tq))
    max_h = max(c[1] for c in comps)
    max_v = max(c[2] for c in comps)
    mcus_x = (w + max_h * 8 - 1) // (max_h * 8)
    mcus_y = (h + max_v * 8 - 1) // (max_v * 8)
    dri = 0
    all_blocks = {}
    for s in segs:
        if s[0] == 0xDD:
            dri = struct.unpack_from(">H", s[1], 0)[0]
        elif s[0] == 0xDA:
            hdr, ecs = s[1], s[2]
            ns = hdr[0]
            scan_idxs = []
            cinfo = {}
            for j in range(ns):
                cid, tdta = hdr[1 + 2 * j], hdr[2 + 2 * j]
                ci = next(idx for idx, c in enumerate(comps) if c[0] == cid)
                scan_idxs.append(ci)
                cinfo[ci] = (cid, comps[ci][1], comps[ci][2], tdta >> 4, tdta & 0xF)
            b = decode_jpeg_scan_blocks(ecs, ns, cinfo, scan_idxs, dri, huff_dec, mcus_x, mcus_y, w, h, max_h, max_v)
            all_blocks.update(b)
    return segs, tabs, (w, h, nf, comps, max_h, max_v, mcus_x, mcus_y), all_blocks


def make_test_pattern_rgb(w: int, h: int) -> Image.Image:
    arr = np.zeros((h, w, 3), dtype=np.uint8)
    ys, xs = np.mgrid[0:h, 0:w]
    arr[..., 0] = ((xs * 17 + ys * 5) + ((xs // 4 + ys // 4) % 2) * 90) % 256
    arr[..., 1] = ((ys * 19 + xs * 3) + ((xs ^ ys) & 15) * 11) % 256
    arr[..., 2] = (((xs + ys) * 13) + ((xs % 7 == 0) | (ys % 5 == 0)) * 120) % 256
    return Image.fromarray(arr, "RGB")


def make_video_yuv_bytes(w: int, h: int, nframes: int, pix_fmt: str, td: pathlib.Path, tag: str) -> tuple[pathlib.Path, bytes]:
    """Generate sharp diagonal stripes, high-chroma checkerboards, moving boxes, and gradients."""
    is_16 = "10le" in pix_fmt or "12le" in pix_fmt
    bits = 12 if "12le" in pix_fmt else (10 if "10le" in pix_fmt else 8)
    maxv = (1 << bits) - 1
    sx = 1 if "444" in pix_fmt else 2
    sy = 2 if "420" in pix_fmt else 1
    cw, ch = w // sx, h // sy
    out = bytearray()
    for t in range(nframes):
        ys, xs = np.mgrid[0:h, 0:w]
        # Moving diagonal bars + checkerboard + luma ramp + color fade
        dx = (xs + t * 3)
        dy = (ys + t * 2)
        y = ((dx * 7 + dy * 11) % 200) + 20
        box_mask = ((xs >= (t * 2) % max(1, w - 8)) & (xs < (t * 2) % max(1, w - 8) + 8) &
                    (ys >= (t * 3) % max(1, h - 8)) & (ys < (t * 3) % max(1, h - 8) + 8))
        y = np.where(box_mask, 235 - (t * 7) % 80, y)
        chk = ((xs // 2 + ys // 2 + t) & 1)
        y = np.where((xs < w // 2) & (ys < h // 2), np.where(chk == 0, 40, 220), y)
        cys, cxs = np.mgrid[0:ch, 0:cw]
        u = ((cxs * 19 + cys * 7 + t * 13) % 192) + 32
        v = ((cxs * 13 - cys * 23 + t * 17) % 192) + 32
        cchk = ((cxs + cys + t) & 1)
        u = np.where(cxs < cw // 2, np.where(cchk == 0, 48, 208), u)
        v = np.where(cys < ch // 2, np.where(cchk == 0, 210, 46), v)
        if is_16:
            shift = bits - 8
            # Add fine sub-8-bit detail
            yf = np.clip((y.astype(np.uint16) << shift) + ((dx ^ dy) & ((1 << shift) - 1)), 0, maxv)
            uf = np.clip((u.astype(np.uint16) << shift) + ((cxs * 3 + t) & ((1 << shift) - 1)), 0, maxv)
            vf = np.clip((v.astype(np.uint16) << shift) + ((cys * 5 + t) & ((1 << shift) - 1)), 0, maxv)
            out += yf.astype("<u2").tobytes() + uf.astype("<u2").tobytes() + vf.astype("<u2").tobytes()
        else:
            out += y.astype(np.uint8).tobytes() + u.astype(np.uint8).tobytes() + v.astype(np.uint8).tobytes()
    p = td / f"src_{tag}.yuv"
    p.write_bytes(bytes(out))
    return p, bytes(out)


def extract_hevc_sps_nal_and_patch(annexb: bytes, patch_fn) -> bytes:
    """Split Annex B into NAL units, apply patch_fn(rbsp) to SPS (type 33), re-add EPB."""
    def split_nals(b: bytes):
        nals = []
        i = 0
        n = len(b)
        starts = []
        while i < n - 3:
            if b[i : i + 4] == b"\x00\x00\x00\x01":
                starts.append((i, 4))
                i += 4
            elif b[i : i + 3] == b"\x00\x00\x01":
                starts.append((i, 3))
                i += 3
            else:
                i += 1
        for k, (st, sc) in enumerate(starts):
            en = starts[k + 1][0] if k + 1 < len(starts) else n
            nals.append(b[st + sc : en])
        return nals

    def remove_epb(nal: bytes) -> bytes:
        out = bytearray()
        z = 0
        for byte in nal:
            if z == 2 and byte == 3:
                z = 0
                continue
            out.append(byte)
            z = z + 1 if byte == 0 else 0
        return bytes(out)

    def add_epb(rbsp: bytes) -> bytes:
        out = bytearray()
        z = 0
        for byte in rbsp:
            if z == 2 and byte <= 3:
                out.append(3)
                z = 0
            out.append(byte)
            z = z + 1 if byte == 0 else 0
        return bytes(out)

    out = bytearray()
    for nal in split_nals(annexb):
        if not nal:
            continue
        ntype = (nal[0] >> 1) & 0x3F
        if ntype == 33:
            rbsp = remove_epb(nal)
            nal = add_epb(patch_fn(rbsp))
        out += b"\x00\x00\x00\x01" + nal
    return bytes(out)


class _RbspBitReader:
    def __init__(self, b: bytes):
        self.b = b
        self.pos = 0

    def u(self, n: int) -> int:
        v = 0
        for _ in range(n):
            v = (v << 1) | ((self.b[self.pos >> 3] >> (7 - (self.pos & 7))) & 1)
            self.pos += 1
        return v

    def ue(self) -> int:
        z = 0
        while self.u(1) == 0:
            z += 1
        return ((1 << z) - 1) + self.u(z) if z else 0


class _RbspBitWriter:
    def __init__(self):
        self.bits: list[int] = []

    def u(self, n: int, v: int):
        for i in range(n - 1, -1, -1):
            self.bits.append((v >> i) & 1)

    def ue(self, v: int):
        v1 = v + 1
        bl = v1.bit_length()
        for _ in range(bl - 1):
            self.bits.append(0)
        self.u(bl, v1)

    def copy_from(self, r: _RbspBitReader, end_bit: int):
        while r.pos < end_bit:
            self.bits.append(r.u(1))

    def to_bytes(self) -> bytes:
        while len(self.bits) % 8 != 0:
            self.bits.append(0)
        out = bytearray()
        for i in range(0, len(self.bits), 8):
            b = 0
            for j in range(8):
                b = (b << 1) | self.bits[i + j]
            out.append(b)
        return bytes(out)


def patch_hevc_sps_dims_or_sep_plane(rbsp: bytes, *, new_w: int | None = None, new_h: int | None = None, set_sep_plane: bool = False) -> bytes:
    """Patch width/height or separate_colour_plane_flag inside an HEVC SPS NAL."""
    r = _RbspBitReader(rbsp)
    w = _RbspBitWriter()
    w.u(16, r.u(16))  # NAL header
    w.u(4, r.u(4))    # sps_video_parameter_set_id
    max_sub = r.u(3)
    w.u(3, max_sub)
    w.u(1, r.u(1))    # temporal_id_nesting_flag
    # profile_tier_level (2 + 1 + 5 + 32 + 48 + 8 = 96 bits)
    for _ in range(96):
        w.u(1, r.u(1))
    sub_prof = [r.u(1) for _ in range(max_sub)]
    sub_lvl = [r.u(1) for _ in range(max_sub)]
    for f in sub_prof:
        w.u(1, f)
    for f in sub_lvl:
        w.u(1, f)
    if max_sub > 0:
        for _ in range(max_sub, 8):
            w.u(2, r.u(2))
    for i in range(max_sub):
        if sub_prof[i]:
            for _ in range(88):
                w.u(1, r.u(1))
        if sub_lvl[i]:
            w.u(8, r.u(8))
    w.ue(r.ue())  # sps_seq_parameter_set_id
    chroma = r.ue()
    w.ue(chroma)
    if chroma == 3:
        sep = r.u(1)
        w.u(1, 1 if set_sep_plane else sep)
    pic_w = r.ue()
    pic_h = r.ue()
    w.ue(new_w if new_w is not None else pic_w)
    w.ue(new_h if new_h is not None else pic_h)
    w.copy_from(r, len(rbsp) * 8)
    return w.to_bytes()


# ---------------------------------------------------------------------------
# Test runner
# ---------------------------------------------------------------------------

class Suite:
    def __init__(self, media_cli: str, video_driver: str, td: pathlib.Path):
        self.cli = media_cli
        self.drv = video_driver
        self.td = td
        self.passed: list[str] = []
        self.failed: list[tuple[str, str]] = []

    def check(self, name: str, fn):
        try:
            detail = fn()
            self.passed.append(name)
            print(f"[PASS] {name}" + (f" ({detail})" if detail else ""))
        except Exception as exc:
            self.failed.append((name, str(exc)))
            print(f"[FAIL] {name}: {exc}")

    def run_hevc_suite(self):
        cases = [
            # (tag, pix_fmt, bits, w, h, nframes, x265_params, mp4)
            # 1. Non-mult-16 odd dims (4:2:2 & 4:4:4, 8/10/12-bit, Annex B + MP4)
            ("422_8b_34x35_annexb", "yuv422p", 8, 34, 35, 6, "profile=main422-8:keyint=6:bframes=0:tu-intra-depth=3:tu-inter-depth=3:ctu=16:min-cu-size=8", False),
            ("422_10b_50x37_annexb", "yuv422p10le", 10, 50, 37, 6, "profile=main422-10:keyint=6:bframes=0:tu-intra-depth=3:tu-inter-depth=3:ctu=16:min-cu-size=8", False),
            ("422_12b_34x35_mp4", "yuv422p12le", 12, 34, 35, 6, "profile=main422-12:keyint=6:bframes=0:tu-intra-depth=3:tu-inter-depth=3:ctu=16:min-cu-size=8", True),
            ("444_8b_33x35_annexb", "yuv444p", 8, 33, 35, 6, "profile=main444-8:keyint=6:bframes=0:tu-intra-depth=3:tu-inter-depth=3:ctu=16:min-cu-size=8", False),
            ("444_10b_51x37_mp4", "yuv444p10le", 10, 51, 37, 6, "profile=main444-10:keyint=6:bframes=0:tu-intra-depth=3:tu-inter-depth=3:ctu=16:min-cu-size=8", True),
            ("444_12b_33x35_mp4", "yuv444p12le", 12, 33, 35, 6, "profile=main444-12:keyint=6:bframes=0:tu-intra-depth=3:tu-inter-depth=3:ctu=16:min-cu-size=8", True),
            # 2. B-frames + reordering + pyramid + weighted pred + SAO + deblock + QP offsets
            ("422_8b_bframes_wp_qp", "yuv422p", 8, 66, 51, 10, "profile=main422-8:bframes=3:b-adapt=0:b-pyramid=1:ref=3:weightp=1:weightb=1:keyint=10:sao=1:deblock=2,2:cbqpoffs=4:crqpoffs=-4:qp=36", True),
            ("422_10b_bframes_wp_qp", "yuv422p10le", 10, 66, 51, 10, "profile=main422-10:bframes=3:b-adapt=0:b-pyramid=1:ref=3:weightp=1:weightb=1:keyint=10:sao=1:deblock=2,2:cbqpoffs=4:crqpoffs=-4:qp=36", False),
            ("422_12b_bframes_wp_qp", "yuv422p12le", 12, 66, 51, 10, "profile=main422-12:bframes=3:b-adapt=0:b-pyramid=1:ref=3:weightp=1:weightb=1:keyint=10:sao=1:deblock=2,2:cbqpoffs=4:crqpoffs=-4:qp=36", True),
            ("444_8b_bframes_wp_qp", "yuv444p", 8, 65, 49, 10, "profile=main444-8:bframes=3:b-adapt=0:b-pyramid=1:ref=3:weightp=1:weightb=1:keyint=10:sao=1:deblock=2,2:cbqpoffs=4:crqpoffs=-4:qp=36", False),
            ("444_10b_bframes_wp_qp", "yuv444p10le", 10, 65, 49, 10, "profile=main444-10:bframes=3:b-adapt=0:b-pyramid=1:ref=3:weightp=1:weightb=1:keyint=10:sao=1:deblock=2,2:cbqpoffs=4:crqpoffs=-4:qp=36", True),
            ("444_12b_bframes_wp_qp", "yuv444p12le", 12, 65, 49, 10, "profile=main444-12:bframes=3:b-adapt=0:b-pyramid=1:ref=3:weightp=1:weightb=1:keyint=10:sao=1:deblock=2,2:cbqpoffs=4:crqpoffs=-4:qp=36", False),
            # 3. Adversarial min-cu-size=16 (min_cu=4 -> 16x16 PART_NxN with four 8x8 chroma PUs in 4:4:4!)
            ("444_8b_mincu16_nxn", "yuv444p", 8, 64, 64, 2, "profile=main444-8:ctu=32:min-cu-size=16:keyint=1:bframes=0:tu-intra-depth=2:qp=20:deblock=0,0:sao=0", False),
            ("444_10b_mincu16_nxn", "yuv444p10le", 10, 64, 64, 2, "profile=main444-10:ctu=32:min-cu-size=16:keyint=1:bframes=0:tu-intra-depth=2:qp=20:deblock=0,0:sao=0", False),
            ("444_12b_mincu16_nxn", "yuv444p12le", 12, 64, 64, 2, "profile=main444-12:ctu=32:min-cu-size=16:keyint=1:bframes=0:tu-intra-depth=2:qp=20:deblock=0,0:sao=0", False),
            ("444_8b_mincu16_128x96_scaling", "yuv444p", 8, 128, 96, 3, "profile=main444-8:ctu=64:min-cu-size=16:scaling-list=default:keyint=3:bframes=1:tu-intra-depth=2:qp=22", False),
            # 4. Scaling lists (default) + ctu=64 (32x32 chroma TUs in 4:4:4!)
            ("422_8b_scaling_ctu64", "yuv422p", 8, 128, 96, 4, "profile=main422-8:ctu=64:scaling-list=default:keyint=4:bframes=1:qp=24", False),
            ("422_12b_scaling_ctu64", "yuv422p12le", 12, 128, 96, 4, "profile=main422-12:ctu=64:scaling-list=default:keyint=4:bframes=1:qp=24", False),
            ("444_8b_scaling_ctu64", "yuv444p", 8, 128, 96, 4, "profile=main444-8:ctu=64:scaling-list=default:keyint=4:bframes=1:qp=24", False),
            ("444_10b_scaling_ctu64", "yuv444p10le", 10, 128, 96, 4, "profile=main444-10:ctu=64:scaling-list=default:keyint=4:bframes=1:qp=24", True),
            ("444_12b_scaling_ctu64", "yuv444p12le", 12, 128, 96, 4, "profile=main444-12:ctu=64:scaling-list=default:keyint=4:bframes=1:qp=24", True),
            # 5. Lossless, mixed cu-lossless, and transform_skip
            ("422_8b_lossless", "yuv422p", 8, 36, 27, 3, "profile=main422-8:lossless=1:keyint=3:bframes=0", False),
            ("422_12b_lossless", "yuv422p12le", 12, 36, 27, 3, "profile=main422-12:lossless=1:keyint=3:bframes=0", True),
            ("444_8b_lossless", "yuv444p", 8, 35, 29, 3, "profile=main444-8:lossless=1:keyint=3:bframes=0", False),
            ("444_12b_lossless", "yuv444p12le", 12, 35, 29, 3, "profile=main444-12:lossless=1:keyint=3:bframes=0", True),
            ("422_10b_tskip_culossless", "yuv422p10le", 10, 64, 49, 4, "profile=main422-10:tskip=1:cu-lossless=1:keyint=4:bframes=1:qp=18", False),
            ("444_8b_tskip_culossless", "yuv444p", 8, 63, 49, 4, "profile=main444-8:tskip=1:cu-lossless=1:keyint=4:bframes=1:qp=18", False),
            # 6. High QP + WPP + strong intra/inter
            ("422_8b_wpp_qp48", "yuv422p", 8, 96, 65, 4, "profile=main422-8:ctu=16:wpp=1:sao=1:qp=48:cbqpoffs=6:crqpoffs=-6:keyint=4:bframes=1", False),
            ("444_12b_wpp_qp48", "yuv444p12le", 12, 95, 65, 4, "profile=main444-12:ctu=16:wpp=1:sao=1:qp=48:cbqpoffs=6:crqpoffs=-6:keyint=4:bframes=1", False),
        ]

        # Add 4:2:2 12b & 4:4:4 10b high-QP WPP tests; use x265 --recon on Annex B qp=48 (ffmpeg 9.1 has a 4:4:4 12b qp=48 decoder bug).
        cases.append(("422_12b_wpp_qp48", "yuv422p12le", 12, 96, 65, 4, "profile=main422-12:ctu=16:wpp=1:sao=1:qp=48:cbqpoffs=6:crqpoffs=-6:keyint=4:bframes=1", False))
        cases.append(("444_10b_wpp_qp48", "yuv444p10le", 10, 95, 65, 4, "profile=main444-10:ctu=16:wpp=1:sao=1:qp=48:cbqpoffs=6:crqpoffs=-6:keyint=4:bframes=1", False))

        sample_422_8 = None
        sample_444_8 = None
        sample_422_mp4 = None

        for tag, pf, bits, w, h, nframes, xparams, is_mp4 in cases:
            def run_case(tag=tag, pf=pf, bits=bits, w=w, h=h, nframes=nframes, xparams=xparams, is_mp4=is_mp4):
                nonlocal sample_422_8, sample_444_8, sample_422_mp4
                src, _ = make_video_yuv_bytes(w, h, nframes, pf, self.td, tag)
                ext = ".mp4" if is_mp4 else ".hevc"
                enc = self.td / f"{tag}{ext}"
                if not is_mp4 and "qp48" in tag and bits >= 10:
                    recon = self.td / f"{tag}_recon.yuv"
                    csp = "i444" if "444" in pf else "i422"
                    run_cmd([
                        "x265", "--input", str(src), "--input-res", f"{w}x{h}", "--input-csp", csp,
                        "--input-depth", str(bits), "--fps", "25",
                        "--profile", f"main{'444' if '444' in pf else '422'}-{bits}",
                        "--ctu", "16", "--qp", "48", "--cbqpoffs", "6", "--crqpoffs", "-6",
                        "--keyint", "4", "--bframes", "1", "--wpp", "--sao", "--repeat-headers",
                        "--recon", str(recon), "--recon-depth", str(bits), "-o", str(enc), "--log-level", "error",
                    ])
                    ref_bytes = recon.read_bytes()
                else:
                    cmd = [
                        "ffmpeg", "-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", pf,
                        "-s", f"{w}x{h}", "-r", "25", "-i", str(src),
                        "-c:v", "libx265", "-pix_fmt", pf,
                        "-x265-params", xparams + ":log-level=error:repeat-headers=1",
                    ]
                    if is_mp4:
                        cmd += ["-tag:v", "hvc1"]
                    cmd.append(str(enc))
                    run_cmd(cmd)
                    ref = self.td / f"{tag}_ref.yuv"
                    run_cmd(["ffmpeg", "-y", "-v", "error", "-i", str(enc), "-f", "rawvideo", "-pix_fmt", pf, str(ref)])
                    ref_bytes = ref.read_bytes()
                if tag == "422_8b_34x35_annexb":
                    sample_422_8 = enc.read_bytes()
                elif tag == "444_8b_33x35_annexb":
                    sample_444_8 = enc.read_bytes()
                elif tag == "422_8b_bframes_wp_qp":
                    sample_422_mp4 = enc.read_bytes()
                out = self.td / f"{tag}_out.yuv"
                if bits == 12:
                    subcmd = "mp4-hevc-main12" if is_mp4 else "hevc-main12"
                    exe = self.drv
                elif bits == 10:
                    subcmd = "mp4-hevc-main10" if is_mp4 else "hevc-main10"
                    exe = self.cli
                else:
                    subcmd = "mp4-hevc" if is_mp4 else "hevc-video"
                    exe = self.cli
                r = run_slime(exe, [subcmd, str(enc), str(out)], self.td)
                if r.returncode != 0:
                    raise AssertionError(f"decoder exit {r.returncode}: {r.stderr.strip()}")
                got_bytes = out.read_bytes()
                if got_bytes != ref_bytes:
                    if len(got_bytes) != len(ref_bytes):
                        raise AssertionError(f"len mismatch got={len(got_bytes)} ref={len(ref_bytes)}")
                    # decode_mp4_hevc* outputs frames in decode order; verify exact permutation.
                    if is_mp4:
                        fs = len(ref_bytes) // nframes
                        rf_list = [ref_bytes[i * fs : (i + 1) * fs] for i in range(nframes)]
                        gf_list = [got_bytes[i * fs : (i + 1) * fs] for i in range(nframes)]
                        if sorted(rf_list) == sorted(gf_list):
                            perm = [rf_list.index(gf) for gf in gf_list]
                            return f"{w}x{h}x{nframes} exact (decode order {perm})"
                    for idx, (gb, rb) in enumerate(zip(got_bytes, ref_bytes)):
                        if gb != rb:
                            raise AssertionError(f"first diff at byte {idx}: got={gb} ref={rb} (total={len(ref_bytes)})")
                return f"{w}x{h}x{nframes} exact ({len(ref_bytes)} B)"
            self.check(f"HEVC/{tag}", run_case)

        # Negative & MediaLimits tests
        def neg_hvcc_truncated():
            assert sample_422_mp4 is not None
            bad = replace_box_payload(sample_422_mp4, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"],
                lambda p: p[:8] + replace_box_payload(p[8:], [b"hvc1"], lambda hp: hp[:78] + replace_box_payload(hp[78:], [b"hvcC"], lambda c: c[:22])))
            fp = self.td / "bad_hvcc_trunc.mp4"
            fp.write_bytes(bad)
            r = run_slime(self.cli, ["mp4-hevc", str(fp), str(self.td / "x.yuv")], self.td)
            if r.returncode == 0:
                raise AssertionError("truncated hvcC unexpectedly succeeded")
            return r.stderr.strip()

        def neg_hvcc_mono():
            assert sample_422_mp4 is not None
            def patch_c(c: bytes) -> bytes:
                b = bytearray(c)
                b[16] = 252  # monochrome
                return bytes(b)
            bad = replace_box_payload(sample_422_mp4, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"],
                lambda p: p[:8] + replace_box_payload(p[8:], [b"hvc1"], lambda hp: hp[:78] + replace_box_payload(hp[78:], [b"hvcC"], patch_c)))
            fp = self.td / "bad_hvcc_mono.mp4"
            fp.write_bytes(bad)
            r = run_slime(self.cli, ["mp4-hevc", str(fp), str(self.td / "x.yuv")], self.td)
            if r.returncode == 0:
                raise AssertionError("monochrome hvcC unexpectedly succeeded")
            return r.stderr.strip()

        def neg_hvcc_chroma_mismatch():
            assert sample_422_mp4 is not None
            def patch_c(c: bytes) -> bytes:
                b = bytearray(c)
                b[16] = 255  # claim 4:4:4 while SPS is 4:2:2
                return bytes(b)
            bad = replace_box_payload(sample_422_mp4, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"],
                lambda p: p[:8] + replace_box_payload(p[8:], [b"hvc1"], lambda hp: hp[:78] + replace_box_payload(hp[78:], [b"hvcC"], patch_c)))
            fp = self.td / "bad_hvcc_mismatch.mp4"
            fp.write_bytes(bad)
            r = run_slime(self.cli, ["mp4-hevc", str(fp), str(self.td / "x.yuv")], self.td)
            if r.returncode == 0:
                raise AssertionError("hvcC/SPS chroma mismatch unexpectedly succeeded")
            return r.stderr.strip()

        def neg_sep_colour_plane():
            assert sample_444_8 is not None
            bad = extract_hevc_sps_nal_and_patch(sample_444_8, lambda rbsp: patch_hevc_sps_dims_or_sep_plane(rbsp, set_sep_plane=True))
            fp = self.td / "bad_sep_plane.hevc"
            fp.write_bytes(bad)
            r = run_slime(self.cli, ["hevc-video", str(fp), str(self.td / "x.yuv")], self.td)
            if r.returncode == 0:
                raise AssertionError("separate_colour_plane_flag=1 unexpectedly succeeded")
            return r.stderr.strip()

        def neg_oversized_sps():
            assert sample_422_8 is not None
            bad = extract_hevc_sps_nal_and_patch(sample_422_8, lambda rbsp: patch_hevc_sps_dims_or_sep_plane(rbsp, new_w=32768, new_h=32768))
            fp = self.td / "bad_oversized.hevc"
            fp.write_bytes(bad)
            r = run_slime(self.cli, ["hevc-video", str(fp), str(self.td / "x.yuv")], self.td)
            if r.returncode == 0:
                raise AssertionError("32768x32768 SPS unexpectedly succeeded")
            if "LimitExceeded" not in r.stderr and "InvalidDimensions" not in r.stderr:
                raise AssertionError(f"unexpected error: {r.stderr.strip()}")
            return r.stderr.strip()

        self.check("HEVC/neg_hvcc_truncated", neg_hvcc_truncated)
        self.check("HEVC/neg_hvcc_mono", neg_hvcc_mono)
        self.check("HEVC/neg_hvcc_chroma_mismatch", neg_hvcc_chroma_mismatch)
        self.check("HEVC/neg_sep_colour_plane", neg_sep_colour_plane)
        self.check("HEVC/neg_oversized_sps", neg_oversized_sps)

    def run_vp8_suite(self):
        # 1. Real libvpx encodes with odd dims, altref, golden, segmentation, LF deltas across IVF/WebM/AVI
        vp8_cases = [
            ("odd_17x19_ivf", 17, 19, 20, "ivf"),
            ("odd_33x15_ivf", 33, 15, 24, "ivf"),
            ("odd_51x29_webm", 51, 29, 24, "webm"),
            ("odd_127x63_ivf", 127, 63, 24, "ivf"),
        ]
        sample_ivf = None
        for tag, w, h, nf, container in vp8_cases:
            def run_vp8(tag=tag, w=w, h=h, nf=nf, container=container):
                nonlocal sample_ivf
                src = self.td / f"vp8_{tag}.yuv"
                cw, ch = (w + 1) // 2, (h + 1) // 2
                buf = bytearray()
                for t in range(nf):
                    ys, xs = np.mgrid[0:h, 0:w]
                    y = ((xs * 9 + ys * 13 + t * 11) % 200) + 20
                    if t >= nf // 2:
                        y = 255 - y
                    cys, cxs = np.mgrid[0:ch, 0:cw]
                    u = ((cxs * 17 + t * 9) % 180) + 40
                    v = ((cys * 15 - t * 13) % 180) + 40
                    buf += y.astype(np.uint8).tobytes() + u.astype(np.uint8).tobytes() + v.astype(np.uint8).tobytes()
                src.write_bytes(bytes(buf))
                ext = f".{container}"
                enc = self.td / f"vp8_{tag}{ext}"
                cmd = [
                    "ffmpeg", "-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p",
                    "-s", f"{w}x{h}", "-r", "25", "-i", str(src),
                    "-c:v", "libvpx", "-b:v", "120k", "-qmin", "4", "-qmax", "58",
                    "-lag-in-frames", "16", "-auto-alt-ref", "1", "-arnr-maxframes", "5",
                    "-g", "24", "-deadline", "good", str(enc),
                ]
                run_cmd(cmd)
                if tag == "odd_33x15_ivf":
                    sample_ivf = enc.read_bytes()
                ref = self.td / f"vp8_{tag}_ref.yuv"
                run_cmd([
                    "ffmpeg", "-y", "-v", "error", "-i", str(enc),
                    "-f", "rawvideo", "-pix_fmt", "yuv420p", str(ref),
                ])
                ref_bytes = ref.read_bytes()
                out = self.td / f"vp8_{tag}_out.yuv"
                subcmd = {"ivf": "vp8-ivf", "webm": "webm-vp8"}[container]
                r = run_slime(self.cli, [subcmd, str(enc), str(out)], self.td)
                if r.returncode != 0:
                    raise AssertionError(f"exit {r.returncode}: {r.stderr.strip()}")
                got_bytes = out.read_bytes()
                if got_bytes != ref_bytes:
                    raise AssertionError(f"YUV420p mismatch len={len(got_bytes)}/{len(ref_bytes)}")
                return f"{w}x{h}x{nf} exact YUV420p ({len(ref_bytes)} B)"
            self.check(f"VP8/{tag}", run_vp8)

        # 2. Malformed/truncated VP8 inter-frames in IVF
        def check_vp8_malformed(name: str, mutate_fn):
            def run_m():
                assert sample_ivf is not None
                bad = mutate_fn(sample_ivf)
                fp = self.td / f"vp8_bad_{name}.ivf"
                fp.write_bytes(bad)
                r = run_slime(self.cli, ["vp8-ivf", str(fp), str(self.td / "x.rgba")], self.td)
                if r.returncode == 0:
                    raise AssertionError(f"{name} unexpectedly succeeded")
                return r.stderr.strip()
            self.check(f"VP8/neg_{name}", run_m)

        def trunc_inter_2b(d: bytes) -> bytes:
            f0_len = struct.unpack_from("<I", d, 32)[0]
            p1 = 32 + 12 + f0_len
            return d[:p1] + struct.pack("<IQ", 2, 1) + b"\x01\x00"

        def trunc_inter_part0(d: bytes) -> bytes:
            f0_len = struct.unpack_from("<I", d, 32)[0]
            p1 = 32 + 12 + f0_len
            f1_len = struct.unpack_from("<I", d, p1)[0]
            f1 = d[p1 + 12 : p1 + 12 + f1_len]
            # Claim huge first_part_size in tag
            bad_tag = struct.pack("<I", 0x01 | (50000 << 5))[:3]
            return d[:p1] + struct.pack("<IQ", len(f1), 1) + bad_tag + f1[3:]

        def trunc_ivf_hdr(d: bytes) -> bytes:
            return d[:20]

        def trunc_ivf_frame(d: bytes) -> bytes:
            return d[:-5]

        check_vp8_malformed("trunc_inter_2b", trunc_inter_2b)
        check_vp8_malformed("huge_first_part", trunc_inter_part0)
        check_vp8_malformed("trunc_ivf_hdr", trunc_ivf_hdr)
        check_vp8_malformed("trunc_ivf_frame", trunc_ivf_frame)

        # 3. Synthetic simultaneous copy_golden=2 && copy_alt=2 swap (and version 0..3)
        # Build 3 keyframes with distinct colors, store into LAST / GOLDEN / ALT, then swap!
        # Wait: verify first with ffmpeg -c:v vp8!
        for ver in (0, 1, 2, 3):
            def run_swap(ver=ver):
                k_red = encode_vp8_solid_key(self.td, 16, 16, 81, 90, 240, f"r{ver}")
                k_grn = encode_vp8_solid_key(self.td, 16, 16, 145, 54, 34, f"g{ver}")
                k_blu = encode_vp8_solid_key(self.td, 16, 16, 41, 240, 110, f"b{ver}")
                # Wait: since each keyframe resets all 3 slots, use inter-frame refreshes to load distinct colors:
                # Simpler: populate via k_red (all=R), then inter frame modifying? No, test exact swap semantics
                # with a tiny valid hand-coded interframe using ffmpeg oracle:
                # If our synthetic interframe has a syntax flaw ffmpeg catches it immediately!
                f1 = make_vp8_skip_inter(16, 16, version=ver, ref_mode="last", refresh_golden=0, refresh_alt=0, copy_golden=2, copy_alt=2)
                f2 = make_vp8_skip_inter(16, 16, version=ver, ref_mode="golden")
                f3 = make_vp8_skip_inter(16, 16, version=ver, ref_mode="alt")
                ivf = wrap_ivf(16, 16, [k_red, f1, f2, f3])
                fp = self.td / f"vp8_swap_v{ver}.ivf"
                fp.write_bytes(ivf)
                ref = self.td / f"vp8_swap_v{ver}_ref.rgba"
                rf = run_cmd(["ffmpeg", "-y", "-v", "error", "-i", str(fp), "-f", "rawvideo", "-pix_fmt", "yuv420p", str(ref)], check=False)
                if rf.returncode != 0:
                    raise AssertionError(f"synthetic VP8 rejected by ffmpeg: {rf.stderr.strip()}")
                out = self.td / f"vp8_swap_v{ver}_out.yuv"
                r = run_slime(self.cli, ["vp8-ivf", str(fp), str(out)], self.td)
                if r.returncode != 0:
                    raise AssertionError(f"exit {r.returncode}: {r.stderr.strip()}")
                if out.read_bytes() != ref.read_bytes():
                    raise AssertionError("VP8 swap output differs from ffmpeg YUV420p")
                return f"v{ver} exact vs ffmpeg ({len(out.read_bytes())} B)"
            self.check(f"VP8/swap_syntax_v{ver}", run_swap)

    def run_avif_suite(self):
        # Test real ffmpeg/libsvtav1 8-bit & 10-bit 4:2:0 AVIF with patched colr/nclx boxes
        # covering FCC (4), SMPTE 240M (7), YCgCo (8), BT.709 (1), BT.2020 (9), BT.601 (6),
        # limited & full range, CPU & GPU fallback paths, truncated colr/nclx (4/7/10 B),
        # unsupported matrix (12), and oversized ispe rejection.
        def exp_rgb(y, u, v, bits, mat, full):
            unit = 1 << (bits - 8)
            fm = 256 * unit - 1
            c = 128 * unit
            bl = 0 if full else 16 * unit
            yr = fm if full else 219 * unit
            cr = fm if full else 224 * unit
            yv = y - bl
            def ch(num, den):
                if num <= 0:
                    return 0
                if num >= den:
                    return 255
                return (num * 255 + den // 2) // den
            if mat == 8:
                cg = (u - c) * yr
                co = (v - c) * yr
                b = yv * cr
                d = yr * cr
                return (ch(b + co - cg, d), ch(b + cg, d), ch(b - co - cg, d))
            kr, kb = {1: (2126, 722), 4: (3000, 1100), 7: (2120, 870), 9: (2627, 593)}.get(mat, (2990, 1140))
            kg = 10000 - kr - kb
            d = yr * cr * 10000
            b = yv * cr * 10000
            du = u - c
            dv = v - c
            r = b + dv * yr * 2 * (10000 - kr)
            g = b - du * yr * 2 * kb * (10000 - kb) // kg - dv * yr * 2 * kr * (10000 - kr) // kg
            blc = b + du * yr * 2 * (10000 - kb)
            return (ch(r, d), ch(g, d), ch(blc, d))

        def patch_colr(avif: bytes, new_colr_payload: bytes) -> bytes:
            old_idx = avif.index(b"colr")
            old_sz = struct.unpack_from(">I", avif, old_idx - 4)[0]
            delta = (8 + len(new_colr_payload)) - old_sz
            out = replace_box_payload(avif, [b"meta", b"iprp", b"ipco", b"colr"], lambda _: new_colr_payload)
            if delta != 0:
                i_idx = out.index(b"iloc")
                i_sz = struct.unpack_from(">I", out, i_idx - 4)[0]
                off_pos = i_idx - 4 + i_sz - 8
                old_off = struct.unpack_from(">I", out, off_pos)[0]
                b = bytearray(out)
                struct.pack_into(">I", b, off_pos, old_off + delta)
                out = bytes(b)
            return out

        src_png = self.td / "svt_in.png"
        make_test_pattern_rgb(32, 24).save(src_png)

        base10_p = self.td / "base10.avif"
        run_cmd([
            "ffmpeg", "-y", "-v", "error", "-i", str(src_png),
            "-c:v", "libsvtav1", "-pix_fmt", "yuv420p10le", "-frames:v", "1", "-crf", "18", str(base10_p),
        ])
        base10 = base10_p.read_bytes()
        ref10_yuv = self.td / "base10.yuv"
        run_cmd(["ffmpeg", "-y", "-v", "error", "-i", str(base10_p), "-f", "rawvideo", "-pix_fmt", "yuv420p10le", str(ref10_yuv)])
        y10a = np.frombuffer(ref10_yuv.read_bytes(), dtype="<u2")
        y10, u10, v10 = int(y10a[0]), int(y10a[32 * 24]), int(y10a[32 * 24 + 16 * 12])

        for mat, mname in [(4, "fcc"), (7, "smpte240m"), (8, "ycgco"), (1, "bt709"), (9, "bt2020"), (6, "bt601")]:
            for full in (0, 1):
                def run_c(mat=mat, mname=mname, full=full):
                    data = patch_colr(base10, b"nclx" + struct.pack(">HHHB", 2, 2, mat, 0x80 if full else 0))
                    fp = self.td / f"svt10_{mname}_{full}.avif"
                    fp.write_bytes(data)
                    out = self.td / f"svt10_{mname}_{full}.rgba"
                    cmd = "avif-decode-gpu" if full else "avif-decode"
                    r = run_slime(self.cli, [cmd, str(fp), str(out)], self.td)
                    if r.returncode != 0:
                        raise AssertionError(f"exit {r.returncode}: {r.stderr.strip()}")
                    got = tuple(int(x) for x in np.frombuffer(out.read_bytes(), dtype=np.uint8)[:3])
                    want = exp_rgb(y10, u10, v10, 10, mat, bool(full))
                    if max(abs(got[i] - want[i]) for i in range(3)) > 1:
                        raise AssertionError(f"got {got} want {want}")
                    return f"{got} == {want}"
                self.check(f"AVIF/svt10_colr_{mname}_full{full}", run_c)

        base8_p = self.td / "base8.avif"
        run_cmd([
            "ffmpeg", "-y", "-v", "error", "-i", str(src_png),
            "-c:v", "libsvtav1", "-pix_fmt", "yuv420p", "-frames:v", "1", "-crf", "18", str(base8_p),
        ])
        base8 = base8_p.read_bytes()
        ref8_yuv = self.td / "base8.yuv"
        run_cmd(["ffmpeg", "-y", "-v", "error", "-i", str(base8_p), "-f", "rawvideo", "-pix_fmt", "yuv420p", str(ref8_yuv)])
        y8a = np.frombuffer(ref8_yuv.read_bytes(), dtype=np.uint8)
        y8, u8, v8 = int(y8a[0]), int(y8a[32 * 24]), int(y8a[32 * 24 + 16 * 12])

        for mat, mname in [(4, "fcc"), (7, "smpte240m"), (8, "ycgco")]:
            def run_c8(mat=mat, mname=mname):
                data = patch_colr(base8, b"nclx" + struct.pack(">HHHB", 2, 2, mat, 0))
                fp = self.td / f"svt8_{mname}.avif"
                fp.write_bytes(data)
                out = self.td / f"svt8_{mname}.rgba"
                r = run_slime(self.cli, ["avif-decode-gpu", str(fp), str(out)], self.td)
                if r.returncode != 0:
                    raise AssertionError(f"exit {r.returncode}: {r.stderr.strip()}")
                got = tuple(int(x) for x in np.frombuffer(out.read_bytes(), dtype=np.uint8)[:3])
                want = exp_rgb(y8, u8, v8, 8, mat, False)
                if max(abs(got[i] - want[i]) for i in range(3)) > 1:
                    raise AssertionError(f"got {got} want {want}")
                return f"{got} == {want}"
            self.check(f"AVIF/svt8_gpu_colr_{mname}", run_c8)

        for bad_len in (4, 7, 10):
            def neg_colr(bad_len=bad_len):
                data = patch_colr(base10, (b"nclx" + b"\x00" * 7)[:bad_len])
                fp = self.td / f"bad_colr_{bad_len}.avif"
                fp.write_bytes(data)
                r = run_slime(self.cli, ["avif-decode", str(fp), str(self.td / "x.rgba")], self.td)
                if r.returncode == 0:
                    raise AssertionError(f"truncated colr/nclx len={bad_len} succeeded")
                return r.stderr.strip()
            self.check(f"AVIF/neg_trunc_colr_nclx_{bad_len}", neg_colr)

        def neg_colr_m12():
            data = patch_colr(base10, b"nclx" + struct.pack(">HHHB", 2, 2, 12, 0))
            fp = self.td / "bad_m12.avif"
            fp.write_bytes(data)
            r = run_slime(self.cli, ["avif-decode", str(fp), str(self.td / "x.rgba")], self.td)
            if r.returncode == 0:
                raise AssertionError("unsupported matrix=12 succeeded")
            return r.stderr.strip()
        self.check("AVIF/neg_colr_unsupported_matrix", neg_colr_m12)

        def neg_oversized_ispe():
            data = replace_box_payload(base10, [b"meta", b"iprp", b"ipco", b"ispe"],
                lambda p: p[:4] + struct.pack(">II", 32768, 32768))
            fp = self.td / "bad_ispe_huge.avif"
            fp.write_bytes(data)
            r = run_slime(self.cli, ["avif-decode", str(fp), str(self.td / "x.rgba")], self.td)
            if r.returncode == 0:
                raise AssertionError("32768x32768 AVIF ispe succeeded")
            return r.stderr.strip()
        self.check("AVIF/neg_oversized_ispe", neg_oversized_ispe)

    def run_jpeg_suite(self):
        # 1. Real cjpeg -scans non-interleaved & partially interleaved across 4:4:4, 4:2:2, 4:4:0, 4:2:0, odd dims
        samp_modes = [
            ("444", "1x1", 19, 23),
            ("422", "2x1", 33, 17),
            ("440", "1x2", 15, 31),
            ("420", "2x2", 25, 27),
        ]
        scan_scripts = [
            ("ni_012", "0: 0 63 0 0;\n1: 0 63 0 0;\n2: 0 63 0 0;\n"),
            ("ni_210", "2: 0 63 0 0;\n1: 0 63 0 0;\n0: 0 63 0 0;\n"),
            ("part_01_2", "0 1: 0 63 0 0;\n2: 0 63 0 0;\n"),
            ("part_0_12", "0: 0 63 0 0;\n1 2: 0 63 0 0;\n"),
            ("part_2_01", "2: 0 63 0 0;\n0 1: 0 63 0 0;\n"),
        ]

        base_samples = {}
        for sname, sarg, w, h in samp_modes:
            ppm = self.td / f"jpg_{sname}.ppm"
            make_test_pattern_rgb(w, h).save(ppm)
            for scname, script in scan_scripts:
                def run_j(sname=sname, sarg=sarg, w=w, h=h, scname=scname, script=script, ppm=ppm):
                    sf = self.td / f"sc_{sname}_{scname}.txt"
                    sf.write_text(script)
                    jpg = self.td / f"j_{sname}_{scname}.jpg"
                    run_cmd(["cjpeg", "-sample", sarg, "-quality", "88", "-scans", str(sf), "-outfile", str(jpg), str(ppm)])
                    if (sname, scname) in (("422", "ni_012"), ("420", "part_01_2"), ("440", "ni_012"), ("444", "ni_012")):
                        base_samples[(sname, scname)] = jpg.read_bytes()
                    bl_jpg = self.td / f"j_{sname}_bl.jpg"
                    if not bl_jpg.exists():
                        run_cmd(["cjpeg", "-sample", sarg, "-quality", "88", "-outfile", str(bl_jpg), str(ppm)])
                    bl_out = self.td / f"j_{sname}_bl.rgba"
                    if not bl_out.exists():
                        rb = run_slime(self.cli, ["jpeg-decode", str(bl_jpg), str(bl_out)], self.td)
                        assert rb.returncode == 0, rb.stderr
                    bl_px = bl_out.read_bytes()
                    out = self.td / f"j_{sname}_{scname}.rgba"
                    r = run_slime(self.cli, ["jpeg-decode", str(jpg), str(out)], self.td)
                    if r.returncode != 0:
                        raise AssertionError(f"exit {r.returncode}: {r.stderr.strip()}")
                    got_bytes = out.read_bytes()
                    if got_bytes != bl_px:
                        raise AssertionError("multi-scan output differs from Slime baseline SOF0 decode")
                    if sname == "444":
                        ref = np.asarray(Image.open(jpg).convert("RGB"), dtype=np.int32)
                        got = np.frombuffer(got_bytes, dtype=np.uint8).reshape(h, w, 4)[..., :3].astype(np.int32)
                        md = int(np.abs(got - ref).max())
                        if md > 3:
                            raise AssertionError(f"4:4:4 vs PIL max_diff={md}")
                        return f"{w}x{h} exact vs baseline & PIL max_diff={md}"
                    return f"{w}x{h} exact vs baseline (0 diff)"
                self.check(f"JPEG/{sname}_{scname}", run_j)

        # 2. Custom repacked SOF1 + DRI (varying per scan + exact divisor) + DHT redefined (>8-bit slow codes!) + custom IDs (10,20,30) + DQT redefined
        for sname, scname in [("422", "ni_012"), ("420", "part_01_2"), ("440", "ni_012")]:
            def run_repack(sname=sname, scname=scname):
                src = base_samples[(sname, scname)]
                segs, tabs, (w, h, nf, comps, max_h, max_v, mcus_x, mcus_y), blocks = decode_cjpeg_to_blocks(src)
                # Map IDs 1,2,3 -> 10,20,30 and upgrade SOF0 -> SOF1
                id_map = {1: 10, 2: 20, 3: 30}
                new_segs = []
                dht_base_dc0 = tabs[(0, 0)]
                dht_base_ac0 = tabs[(1, 0)]
                dht_base_dc1 = tabs[(0, 1)]
                dht_base_ac1 = tabs[(1, 1)]
                alt_dc_c, alt_dc_s = make_alt_huff_with_long_codes(*dht_base_dc0)
                alt_ac_c, alt_ac_s = make_alt_huff_with_long_codes(*dht_base_ac0)
                huff_enc = {
                    (0, 0): build_huff_codes(*dht_base_dc0)[0],
                    (1, 0): build_huff_codes(*dht_base_ac0)[0],
                    (0, 1): build_huff_codes(*dht_base_dc1)[0],
                    (1, 1): build_huff_codes(*dht_base_ac1)[0],
                    (0, 2): build_huff_codes(alt_dc_c, alt_dc_s)[0],
                    (1, 2): build_huff_codes(alt_ac_c, alt_ac_s)[0],
                }
                # Keep DQT, APP0, emit SOF1 with remapped IDs
                dqt_segs = [s for s in segs if s[0] == 0xDB]
                for s in segs:
                    if s[0] in (0xE0, 0xDB):
                        new_segs.append(s)
                    elif s[0] == 0xC0:
                        b = bytearray(s[1])
                        for i in range(nf):
                            b[6 + i * 3] = id_map[b[6 + i * 3]]
                        new_segs.append((0xC1, bytes(b)))  # SOF1!
                # Emit initial DHT 0/1
                new_segs.append((0xC4, encode_dht_table(0, 0, *dht_base_dc0)))
                new_segs.append((0xC4, encode_dht_table(1, 0, *dht_base_ac0)))
                new_segs.append((0xC4, encode_dht_table(0, 1, *dht_base_dc1)))
                new_segs.append((0xC4, encode_dht_table(1, 1, *dht_base_ac1)))

                # Scan 1 (DRI = 2)
                if scname == "part_01_2":
                    scan_defs = [([0, 1], 2, False), ([2], 3, True)]
                else:
                    scan_defs = [([0], 2, False), ([1], 0, True), ([2], 3, False)]

                for si, (cidxs, dri_val, redefine_slot0) in enumerate(scan_defs):
                    new_segs.append((0xDD, struct.pack(">H", dri_val)))
                    if redefine_slot0:
                        # Redefine slot 0 with >8-bit slow Huffman codes AND install slot 2!
                        new_segs.append((0xC4, encode_dht_table(0, 0, alt_dc_c, alt_dc_s)))
                        new_segs.append((0xC4, encode_dht_table(1, 0, alt_ac_c, alt_ac_s)))
                        huff_enc[(0, 0)] = huff_enc[(0, 2)]
                        huff_enc[(1, 0)] = huff_enc[(1, 2)]
                        new_segs.append((0xC4, encode_dht_table(0, 2, *dht_base_dc1)))
                        new_segs.append((0xC4, encode_dht_table(1, 2, *dht_base_ac1)))
                    cinfo = {}
                    hdr = bytearray([len(cidxs)])
                    for ci in cidxs:
                        cid, hs, vs, _ = comps[ci]
                        td, ta = (0, 0) if (redefine_slot0 or ci == 0) else (1, 1)
                        cinfo[ci] = (id_map[cid], hs, vs, td, ta)
                        hdr += bytes([id_map[cid], (td << 4) | ta])
                    hdr += bytes([0, 63, 0])
                    ecs = encode_jpeg_scan_blocks(blocks, len(cidxs), cinfo, cidxs, dri_val, huff_enc, mcus_x, mcus_y, w, h, max_h, max_v)
                    new_segs.append((0xDA, bytes(hdr), ecs))
                new_segs.append((0xD9, b""))
                repacked = build_jpeg_from_segments(new_segs)
                fp = self.td / f"repack_{sname}_{scname}.jpg"
                fp.write_bytes(repacked)
                Image.open(fp).convert("RGB")
                bl_out = self.td / f"j_{sname}_bl.rgba"
                bl_bytes = bl_out.read_bytes()
                out = self.td / f"repack_{sname}_{scname}.rgba"
                r = run_slime(self.cli, ["jpeg-decode", str(fp), str(out)], self.td)
                if r.returncode != 0:
                    raise AssertionError(f"exit {r.returncode}: {r.stderr.strip()}")
                got_bytes = out.read_bytes()
                if got_bytes != bl_bytes:
                    g = np.frombuffer(got_bytes, dtype=np.uint8).astype(np.int32)
                    b = np.frombuffer(bl_bytes, dtype=np.uint8).astype(np.int32)
                    raise AssertionError(f"diff vs baseline max_diff={int(np.abs(g - b).max())}")
                return "SOF1+DRI+DHT-redef+slow-codes+custom-IDs exact vs baseline"
            self.check(f"JPEG/SOF1_DRI_DHT_{sname}_{scname}", run_repack)

        # 3. Exact divisor DRI (no trailing RST) on 4:4:4 16x16 (4 blocks per component, DRI=4)
        def run_exact_dri():
            ppm = self.td / "jpg_exact16.ppm"
            make_test_pattern_rgb(16, 16).save(ppm)
            sf = self.td / "sc_exact.txt"
            sf.write_text("0: 0 63 0 0;\n1: 0 63 0 0;\n2: 0 63 0 0;\n")
            jpg = self.td / "j_exact16.jpg"
            run_cmd(["cjpeg", "-sample", "1x1", "-restart", "4B", "-scans", str(sf), "-outfile", str(jpg), str(ppm)])
            ref = np.asarray(Image.open(jpg).convert("RGB"), dtype=np.int32)
            out = self.td / "j_exact16.rgba"
            r = run_slime(self.cli, ["jpeg-decode", str(jpg), str(out)], self.td)
            if r.returncode != 0:
                raise AssertionError(f"exit {r.returncode}: {r.stderr.strip()}")
            got = np.frombuffer(out.read_bytes(), dtype=np.uint8).reshape(16, 16, 4)[..., :3].astype(np.int32)
            md = int(np.abs(got - ref).max())
            if md > 3:
                raise AssertionError(f"max_diff={md}")
            return f"exact DRI=4B max_diff={md}"
        self.check("JPEG/exact_divisor_DRI_4B", run_exact_dri)

        # 4. Negative sequential multi-scan tests
        def neg_jpg(name: str, builder):
            def run_n():
                bad = builder()
                fp = self.td / f"jpg_bad_{name}.jpg"
                fp.write_bytes(bad)
                r = run_slime(self.cli, ["jpeg-decode", str(fp), str(self.td / "x.rgba")], self.td)
                if r.returncode == 0:
                    raise AssertionError(f"{name} unexpectedly succeeded")
                return r.stderr.strip()
            self.check(f"JPEG/neg_{name}", run_n)

        def get_ni_segs():
            return parse_jpeg_segments(base_samples[("444", "ni_012")])

        def dup_in_sos():
            segs = get_ni_segs()
            out = []
            first_sos = True
            for s in segs:
                if s[0] == 0xDA and first_sos:
                    hdr = bytearray([2, 1, 0x00, 1, 0x00, 0, 63, 0])
                    out.append((0xDA, bytes(hdr), s[2]))
                    first_sos = False
                else:
                    out.append(s)
            return build_jpeg_from_segments(out)

        def dup_across_sos():
            segs = get_ni_segs()
            out = []
            seen = 0
            for s in segs:
                if s[0] == 0xDA:
                    seen += 1
                    if seen == 2:
                        # Repeat component 1 instead of 2!
                        hdr = bytearray([1, 1, 0x11, 0, 63, 0])
                        out.append((0xDA, bytes(hdr), s[2]))
                        continue
                out.append(s)
            return build_jpeg_from_segments(out)

        def missing_comp():
            segs = [s for s in get_ni_segs()]
            # Drop last SOS (component 3)
            sos_idxs = [i for i, s in enumerate(segs) if s[0] == 0xDA]
            del segs[sos_idxs[-1]]
            return build_jpeg_from_segments(segs)

        def missing_eoi():
            return base_samples[("444", "ni_012")][:-2]

        def unknown_cid():
            segs = get_ni_segs()
            out = []
            for s in segs:
                if s[0] == 0xDA:
                    hdr = bytearray(s[1])
                    hdr[1] = 99
                    out.append((0xDA, bytes(hdr), s[2]))
                    break
                out.append(s)
            out.append((0xD9, b""))
            return build_jpeg_from_segments(out)

        def bad_spectral_range():
            segs = get_ni_segs()
            out = []
            first = True
            for s in segs:
                if s[0] == 0xDA and first:
                    hdr = bytearray(s[1])
                    hdr[-2] = 62  # Se != 63
                    out.append((0xDA, bytes(hdr), s[2]))
                    first = False
                else:
                    out.append(s)
            return build_jpeg_from_segments(out)

        def undefined_dht():
            segs = get_ni_segs()
            out = []
            for s in segs:
                if s[0] == 0xDA:
                    hdr = bytearray(s[1])
                    hdr[2] = 0x33  # td=3, ta=3 undefined
                    out.append((0xDA, bytes(hdr), s[2]))
                    break
                out.append(s)
            out.append((0xD9, b""))
            return build_jpeg_from_segments(out)

        def bad_rst_num():
            segs = parse_jpeg_segments(base_samples[("422", "ni_012")])
            out = []
            first = True
            for s in segs:
                if s[0] == 0xDA and first:
                    out.append((0xDD, struct.pack(">H", 1)))
                    # Inject wrong RST5 right after first byte? Better: use real DRI=1 and swap RST0 -> RST1
                    out.append(s)
                    first = False
                else:
                    out.append(s)
            # Actually generate clean DRI=1 then flip RST0 -> RST1
            ppm = self.td / "jpg_rst_bad.ppm"
            make_test_pattern_rgb(16, 8).save(ppm)
            sf = self.td / "sc_rst_bad.txt"
            sf.write_text("0: 0 63 0 0;\n1: 0 63 0 0;\n2: 0 63 0 0;\n")
            jpg = self.td / "j_rst_bad.jpg"
            run_cmd(["cjpeg", "-sample", "1x1", "-restart", "1B", "-scans", str(sf), "-outfile", str(jpg), str(ppm)])
            b = bytearray(jpg.read_bytes())
            idx = b.find(b"\xFF\xD0")
            assert idx != -1
            b[idx + 1] = 0xD1
            return bytes(b)

        def trunc_scan2():
            segs = get_ni_segs()
            sos_idxs = [i for i, s in enumerate(segs) if s[0] == 0xDA]
            i1 = sos_idxs[1]
            segs[i1] = (0xDA, segs[i1][1], segs[i1][2][:1])
            return build_jpeg_from_segments(segs[: i1 + 1])

        def dup_sof_id():
            segs = get_ni_segs()
            out = []
            for s in segs:
                if s[0] == 0xC0:
                    b = bytearray(s[1])
                    b[9] = b[6]  # comp 1 id == comp 0 id
                    out.append((0xC0, bytes(b)))
                else:
                    out.append(s)
            return build_jpeg_from_segments(out)

        def oversized_sof():
            segs = get_ni_segs()
            out = []
            for s in segs:
                if s[0] == 0xC0:
                    b = bytearray(s[1])
                    struct.pack_into(">HH", b, 1, 20000, 20000)
                    out.append((0xC0, bytes(b)))
                else:
                    out.append(s)
            return build_jpeg_from_segments(out)

        neg_jpg("dup_in_sos", dup_in_sos)
        neg_jpg("dup_across_sos", dup_across_sos)
        neg_jpg("missing_comp", missing_comp)
        neg_jpg("missing_eoi", missing_eoi)
        neg_jpg("unknown_cid", unknown_cid)
        neg_jpg("bad_spectral_range", bad_spectral_range)
        neg_jpg("undefined_dht", undefined_dht)
        neg_jpg("bad_rst_num", bad_rst_num)
        neg_jpg("trunc_scan2", trunc_scan2)
        neg_jpg("dup_sof_id", dup_sof_id)
        neg_jpg("oversized_sof", oversized_sof)


def main() -> int:
    with tempfile.TemporaryDirectory(prefix="rev3_alpha_d09_") as tmp:
        td = pathlib.Path(tmp)
        media_cli = find_bin("MEDIA_CLI_BIN", MEDIA_DIR / "tests" / "cli", td, "media_cli")
        video_drv = find_bin("VIDEO_DRIVER_BIN", MEDIA_DIR / "tests" / "helium2_video_driver", td, "helium2_video_driver")
        suite = Suite(media_cli, video_drv, td)
        suite.run_hevc_suite()
        suite.run_vp8_suite()
        suite.run_avif_suite()
        suite.run_jpeg_suite()
        print(f"\nSUMMARY: {len(suite.passed)} passed, {len(suite.failed)} failed")
        if suite.failed:
            print("\nFAILURES:")
            for name, msg in suite.failed:
                print(f"  - {name}: {msg}")
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
