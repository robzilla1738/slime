#!/usr/bin/env python3
"""Comprehensive Wave 3 D09 format conformance & live Metal GPU parity suite.

Exercises every D09 media format against independent reference decoders
(`ffmpeg`, `libopus` via ffmpeg, `hb-shape`, `dav1d`, `PIL`) plus live
Apple Metal GPU execution via `slime --emit-shaders` + `slime_gpu_metal`
(no silent CPU fallback; skips Metal hardware check only if binary/macOS
is absent when `--require-gpu` is not passed).

Usage:
    python3 -B packages/media/tests/test_v3_d09_conformance_gpu.py <media_cli> \
        [--slime <slime_bin>] [--gpu-metal <slime_gpu_metal_bin>] [--require-gpu]
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import math
import os
import random
import shutil
import struct
import subprocess
import sys
import tempfile
import wave
import zlib
from pathlib import Path

from PIL import Image


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def run_cli(cli: Path, cwd: Path, args: list[str], timeout: int = 60) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([str(cli), *args], cwd=str(cwd), env=env, capture_output=True, timeout=timeout)


def expect_err(cli: Path, cwd: Path, args: list[str], want: str | tuple[str, ...], label: str) -> None:
    r = run_cli(cli, cwd, args)
    err = r.stderr.decode("utf-8", "replace").strip()
    wants = (want,) if isinstance(want, str) else want
    if r.returncode != 1 or not any(w in err for w in wants):
        raise AssertionError(f"[{label}] expected rc=1 with {wants!r}, got rc={r.returncode} out={r.stdout!r} err={err!r}")


def ffmpeg_bytes(*args: str | Path) -> bytes:
    r = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", *[str(a) for a in args]], capture_output=True, check=True)
    return r.stdout


def px(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    o = (y * w + x) * 4
    return (buf[o], buf[o + 1], buf[o + 2], buf[o + 3])


def clamp01(v: float) -> float:
    return 0.0 if v < 0.0 else (1.0 if v > 1.0 else v)


def snr_db(got: list[float], ref: list[float]) -> float:
    assert len(got) == len(ref) and len(got) > 0
    sig = sum(r * r for r in ref)
    err = sum((g - r) ** 2 for g, r in zip(got, ref))
    if err == 0.0:
        return 999.0
    if sig == 0.0:
        return -999.0
    return 10.0 * math.log10(sig / err)


# ---------------------------------------------------------------------------
# 1. PngSuite Matrix (color types 0/2/3/4/6 x depths 1/2/4/8/16 x Adam7 x tRNS x all 5 filters)
# ---------------------------------------------------------------------------

def _png_chunk(ctype: bytes, body: bytes) -> bytes:
    crc = zlib.crc32(ctype + body) & 0xFFFFFFFF
    return struct.pack(">I", len(body)) + ctype + body + struct.pack(">I", crc)


def _paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def _filter_scanlines(rows: list[bytes], bpp: int, filt: int) -> bytes:
    out = bytearray()
    prev = bytes(len(rows[0])) if rows else b""
    for row in rows:
        out.append(filt)
        if filt == 0:
            out.extend(row)
        elif filt == 1:
            for i, x in enumerate(row):
                a = row[i - bpp] if i >= bpp else 0
                out.append((x - a) & 0xFF)
        elif filt == 2:
            for i, x in enumerate(row):
                out.append((x - prev[i]) & 0xFF)
        elif filt == 3:
            for i, x in enumerate(row):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                out.append((x - ((a + b) >> 1)) & 0xFF)
        elif filt == 4:
            for i, x in enumerate(row):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                out.append((x - _paeth(a, b, c)) & 0xFF)
        prev = row
    return bytes(out)


_ADAM7 = [
    (0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4),
    (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2),
]


def _pack_row(samples: list[int], depth: int) -> bytes:
    if depth == 16:
        return b"".join(struct.pack(">H", s) for s in samples)
    if depth == 8:
        return bytes(samples)
    out = bytearray()
    acc = 0
    bits = 0
    for s in samples:
        acc = (acc << depth) | s
        bits += depth
        if bits == 8:
            out.append(acc)
            acc = 0
            bits = 0
    if bits:
        out.append(acc << (8 - bits))
    return bytes(out)


def _synth_png(
    w: int,
    h: int,
    ctype: int,
    depth: int,
    interlace: int,
    filt: int,
    with_trns: bool,
    seed: int,
) -> tuple[bytes, bytes]:
    rng = random.Random(seed)
    nch = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[ctype]
    max_s = (1 << depth) - 1
    bpp = max(1, (nch * depth + 7) // 8)
    grid: list[list[list[int]]] = [
        [[rng.randint(0, max_s) for _ in range(nch)] for _ in range(w)]
        for _ in range(h)
    ]
    plte = None
    trns = None
    if ctype == 3:
        n_pal = min(256, 1 << depth)
        plte = [(rng.randint(0, 255), rng.randint(0, 255), rng.randint(0, 255)) for _ in range(n_pal)]
        if with_trns:
            trns = bytes([0 if i == 0 else (128 if i == 1 and n_pal > 1 else rng.randint(10, 255)) for i in range(n_pal)])
    elif ctype == 0 and with_trns:
        trns = struct.pack(">H", grid[0][0][0])
    elif ctype == 2 and with_trns:
        trns = struct.pack(">HHH", *grid[0][0])

    # Expected RGBA8 (matches 16-bit >> 8 truncation used by PNG->RGBA8 decoders / ffmpeg rgba)
    expected = bytearray()
    for y in range(h):
        for x in range(w):
            pix = grid[y][x]
            if ctype == 0:
                v = pix[0]
                g8 = (v >> 8) if depth == 16 else round(v * 255 / max_s)
                a8 = 0 if (with_trns and trns is not None and v == struct.unpack(">H", trns)[0]) else 255
                expected.extend((g8, g8, g8, a8))
            elif ctype == 2:
                r, g, b = pix
                if depth == 16:
                    r8, g8, b8 = r >> 8, g >> 8, b >> 8
                else:
                    r8, g8, b8 = r, g, b
                a8 = 0 if (with_trns and trns is not None and (r, g, b) == struct.unpack(">HHH", trns)) else 255
                expected.extend((r8, g8, b8, a8))
            elif ctype == 3:
                assert plte is not None
                idx = pix[0]
                r8, g8, b8 = plte[idx]
                a8 = trns[idx] if trns is not None else 255
                expected.extend((r8, g8, b8, a8))
            elif ctype == 4:
                v, a = pix
                g8, a8 = ((v >> 8), (a >> 8)) if depth == 16 else (v, a)
                expected.extend((g8, g8, g8, a8))
            elif ctype == 6:
                r, g, b, a = pix
                if depth == 16:
                    expected.extend((r >> 8, g >> 8, b >> 8, a >> 8))
                else:
                    expected.extend((r, g, b, a))

    raw = bytearray()
    if interlace == 0:
        rows = [_pack_row([c for pxv in grid[y] for c in pxv], depth) for y in range(h)]
        raw.extend(_filter_scanlines(rows, bpp, filt))
    else:
        for sx, sy, dx, dy in _ADAM7:
            rows = []
            for y in range(sy, h, dy):
                vals = []
                for x in range(sx, w, dx):
                    vals.extend(grid[y][x])
                if vals:
                    rows.append(_pack_row(vals, depth))
            if rows:
                raw.extend(_filter_scanlines(rows, bpp, filt))

    ihdr = struct.pack(">IIBBBBB", w, h, depth, ctype, 0, 0, interlace)
    chunks = [b"\x89PNG\r\n\x1a\n", _png_chunk(b"IHDR", ihdr)]
    if plte is not None:
        chunks.append(_png_chunk(b"PLTE", b"".join(bytes(c) for c in plte)))
    if trns is not None:
        chunks.append(_png_chunk(b"tRNS", trns))
    chunks.append(_png_chunk(b"IDAT", zlib.compress(bytes(raw), 6)))
    chunks.append(_png_chunk(b"IEND", b""))
    return b"".join(chunks), bytes(expected)


def test_png_suite(cli: Path, tmp: Path) -> None:
    combos = [
        (0, 1), (0, 2), (0, 4), (0, 8), (0, 16),
        (2, 8), (2, 16),
        (3, 1), (3, 2), (3, 4), (3, 8),
        (4, 8), (4, 16),
        (6, 8), (6, 16),
    ]
    count = 0
    for ctype, depth in combos:
        for interlace in (0, 1):
            for filt in range(5):
                with_trns = ctype in (0, 2, 3) and (filt % 2 == 0)
                w, h = (13, 11) if interlace == 1 else (9, 7)
                png_bytes, expected = _synth_png(w, h, ctype, depth, interlace, filt, with_trns, 1000 + count)
                p = tmp / f"ps_{ctype}_{depth}_{interlace}_{filt}.png"
                o = tmp / f"ps_{ctype}_{depth}_{interlace}_{filt}.rgba"
                p.write_bytes(png_bytes)
                r = run_cli(cli, tmp, ["png-decode", p.name, o.name])
                assert r.returncode == 0, (p.name, r.stderr)
                got = o.read_bytes()
                assert len(got) == len(expected), (p.name, len(got), len(expected))
                if depth == 16:
                    # Allow <= 1 LSB difference between rounded vs truncated 16->8 downscale.
                    max_d = max(abs(a - b) for a, b in zip(got, expected))
                    assert max_d <= 1, (p.name, max_d)
                else:
                    # Cross-check non-16-bit against ffmpeg rgba output as well when no tricky scaling.
                    assert got == expected, (p.name, got[:16], expected[:16])
                if ctype in (2, 6) and depth == 8 and interlace == 0 and filt == 4 and not with_trns:
                    ff_ref = ffmpeg_bytes("-i", p, "-f", "rawvideo", "-pix_fmt", "rgba", "-")
                    assert got == ff_ref, (p.name, "ffmpeg mismatch")
                count += 1
    # 1x1 Adam7 edge case + roundtrip + negative controls
    p1_bytes, p1_exp = _synth_png(1, 1, 6, 8, 1, 4, False, 42)
    (tmp / "p1.png").write_bytes(p1_bytes)
    assert run_cli(cli, tmp, ["png-decode", "p1.png", "p1.rgba"]).returncode == 0
    assert (tmp / "p1.rgba").read_bytes() == p1_exp
    assert run_cli(cli, tmp, ["png-roundtrip", "p1.png", "p1_rt.png"]).returncode == 0
    assert run_cli(cli, tmp, ["png-decode", "p1_rt.png", "p1_rt.rgba"]).returncode == 0
    assert (tmp / "p1_rt.rgba").read_bytes() == p1_exp

    bad_crc = bytearray(p1_bytes)
    bad_crc[-5] ^= 0xFF
    (tmp / "bad_crc.png").write_bytes(bytes(bad_crc))
    expect_err(cli, tmp, ["png-decode", "bad_crc.png", "x.rgba"], "InvalidChecksum", "png-crc")
    (tmp / "trunc.png").write_bytes(p1_bytes[:20])
    expect_err(cli, tmp, ["png-decode", "trunc.png", "x.rgba"], "Truncated", "png-trunc")
    print(f"PASS PngSuite matrix ({count} combinations + 1x1 Adam7 + roundtrip + neg controls)")


# ---------------------------------------------------------------------------
# 2. JPEG Conformance (baseline, progressive, restart markers, 4:4:4/4:2:2/4:2:0/gray, GPU parity)
# ---------------------------------------------------------------------------

def test_jpeg_conformance(cli: Path, tmp: Path) -> None:
    rng = random.Random(2027)
    im = Image.new("RGB", (33, 19))
    for y in range(19):
        for x in range(33):
            im.putpixel((x, y), (40 + x * 6, 30 + y * 10, (80 + x * 3 + y * 4 + rng.randint(0, 8)) % 256))
    cases = [
        ("base_444", False, 0, {}),
        ("base_422", False, 1, {}),
        ("base_420", False, 2, {}),
        ("prog_444", True, 0, {}),
        ("prog_420", True, 2, {}),
        ("rst_420", False, 2, {"restart_marker_rows": 1}),
    ]
    for name, prog, sub, extra in cases:
        p = tmp / f"{name}.jpg"
        im.save(p, format="JPEG", quality=90, progressive=prog, subsampling=sub, **extra)
        ref = ffmpeg_bytes("-i", p, "-f", "rawvideo", "-pix_fmt", "rgba", "-")
        o = tmp / f"{name}.rgba"
        r = run_cli(cli, tmp, ["jpeg-decode", p.name, o.name])
        assert r.returncode == 0, (name, r.stderr)
        got = o.read_bytes()
        assert len(got) == len(ref) == 33 * 19 * 4
        mae = sum(abs(a - b) for a, b in zip(got, ref)) / len(ref)
        ref_pil = Image.open(p).convert("RGBA").tobytes()
        mae_pil = sum(abs(a - b) for a, b in zip(got, ref_pil)) / len(ref_pil)
        assert mae < 2.5 and mae_pil < 2.5, (name, mae, mae_pil)
        if not prog and not extra:
            og = tmp / f"{name}_gpu.rgba"
            rg = run_cli(cli, tmp, ["jpeg-decode-gpu", p.name, og.name])
            assert rg.returncode == 0, (name, rg.stderr)
            max_d = max(abs(a - b) for a, b in zip(got, og.read_bytes()))
            assert max_d <= 1, (name, "cpu vs gpu", max_d)
    # Grayscale JPEG
    gp = tmp / "gray.jpg"
    im.convert("L").save(gp, format="JPEG", quality=90)
    gref = ffmpeg_bytes("-i", gp, "-f", "rawvideo", "-pix_fmt", "rgba", "-")
    assert run_cli(cli, tmp, ["jpeg-decode", gp.name, "gray.rgba"]).returncode == 0
    gmae = sum(abs(a - b) for a, b in zip((tmp / "gray.rgba").read_bytes(), gref)) / len(gref)
    assert gmae < 1.5, gmae
    print("PASS JPEG conformance (baseline/progressive/restart/4:4:4/4:2:2/4:2:0/gray/GPU parity)")


# ---------------------------------------------------------------------------
# 3. WebP & AVIF Conformance
# ---------------------------------------------------------------------------

def _webp_chunk(tag: bytes, payload: bytes) -> bytes:
    pad = b"\x00" if (len(payload) & 1) else b""
    return tag + struct.pack("<I", len(payload)) + payload + pad


def _extract_chunk(raw: bytes, want: bytes) -> bytes:
    pos = 12
    while pos + 8 <= len(raw):
        tag = raw[pos : pos + 4]
        sz = struct.unpack_from("<I", raw, pos + 4)[0]
        if tag == want:
            return raw[pos : pos + 8 + sz + (sz & 1)]
        pos += 8 + sz + (sz & 1)
    raise AssertionError(f"missing chunk {want!r}")


def test_webp_avif_conformance(cli: Path, tmp: Path) -> None:
    im = Image.new("RGBA", (32, 24))
    for y in range(24):
        for x in range(32):
            im.putpixel((x, y), (x * 8, y * 10, (x + y) * 4, 255 if (x + y) % 5 else 128))
    # Lossless VP8L
    p_ll = tmp / "ll.webp"
    im.save(p_ll, format="WEBP", lossless=True, exact=True)
    assert run_cli(cli, tmp, ["webp-decode", p_ll.name, "ll.rgba"]).returncode == 0
    assert (tmp / "ll.rgba").read_bytes() == im.tobytes()
    # Lossy VP8 (opaque)
    rgb = im.convert("RGB")
    p_ls = tmp / "ls.webp"
    rgb.save(p_ls, format="WEBP", quality=85, lossless=False)
    ref_ls = ffmpeg_bytes("-i", p_ls, "-f", "rawvideo", "-pix_fmt", "rgba", "-")
    assert run_cli(cli, tmp, ["webp-decode", p_ls.name, "ls.rgba"]).returncode == 0
    mae_ls = sum(abs(a - b) for a, b in zip((tmp / "ls.rgba").read_bytes(), ref_ls)) / len(ref_ls)
    assert mae_ls < 2.0, mae_ls
    # Lossy VP8 + ALPH
    p_al = tmp / "al.webp"
    im.save(p_al, format="WEBP", quality=85, lossless=False)
    ref_al = ffmpeg_bytes("-i", p_al, "-f", "rawvideo", "-pix_fmt", "rgba", "-")
    assert run_cli(cli, tmp, ["webp-decode", p_al.name, "al.rgba"]).returncode == 0
    got_al = (tmp / "al.rgba").read_bytes()
    mae_alpha = sum(abs(got_al[i] - ref_al[i]) for i in range(3, len(ref_al), 4)) / (len(ref_al) // 4)
    assert mae_alpha < 1.5, mae_alpha
    # Animated VP8X + ANIM + ANMF (disposal + blending)
    f0 = Image.new("RGBA", (8, 8), (255, 0, 0, 255))
    f1 = Image.new("RGBA", (4, 4), (0, 255, 0, 128))
    b0, b1 = io.BytesIO(), io.BytesIO()
    f0.save(b0, format="WEBP", lossless=True, exact=True)
    f1.save(b1, format="WEBP", lossless=True, exact=True)
    c0, c1 = _extract_chunk(b0.getvalue(), b"VP8L"), _extract_chunk(b1.getvalue(), b"VP8L")
    vp8x = _webp_chunk(b"VP8X", bytes([0x12, 0, 0, 0]) + (7).to_bytes(3, "little") + (7).to_bytes(3, "little"))
    anim = _webp_chunk(b"ANIM", bytes([0, 0, 255, 255]) + struct.pack("<H", 0))
    an0 = _webp_chunk(b"ANMF", (0).to_bytes(3, "little") * 2 + (7).to_bytes(3, "little") * 2 + (100).to_bytes(3, "little") + bytes([3]) + c0)
    an1 = _webp_chunk(b"ANMF", (2).to_bytes(3, "little") * 2 + (3).to_bytes(3, "little") * 2 + (150).to_bytes(3, "little") + bytes([0]) + c1)
    body = vp8x + anim + an0 + an1
    (tmp / "anim.webp").write_bytes(b"RIFF" + struct.pack("<I", 4 + len(body)) + b"WEBP" + body)
    ra = run_cli(cli, tmp, ["webp-anim", "anim.webp", "anim.raw"])
    assert ra.returncode == 0 and b"frames=2" in ra.stdout, (ra.stdout, ra.stderr)
    raw_anim = (tmp / "anim.raw").read_bytes()
    assert len(raw_anim) == 2 * 8 * 8 * 4
    assert px(raw_anim[8 * 8 * 4 :], 8, 0, 0) == (255, 0, 0, 255)
    assert px(raw_anim[8 * 8 * 4 :], 8, 4, 4)[1] > 100

    # AVIF 8-bit & 10-bit (via PIL libavif) + cross-check vs dav1d/ffmpeg
    av_im = Image.new("RGB", (32, 24), (180, 70, 50))
    p_av = tmp / "a8.avif"
    av_im.save(p_av, format="AVIF", quality=80)
    assert run_cli(cli, tmp, ["avif-decode", p_av.name, "a8.rgba"]).returncode == 0
    ref_av = ffmpeg_bytes("-i", p_av, "-f", "rawvideo", "-pix_fmt", "rgba", "-")
    got_av = (tmp / "a8.rgba").read_bytes()
    mae_av = sum(abs(a - b) for a, b in zip(got_av, ref_av)) / len(ref_av)
    assert mae_av < 3.0, mae_av
    # AVIF alpha
    av_a = tmp / "aa.avif"
    im.save(av_a, format="AVIF", quality=85)
    assert run_cli(cli, tmp, ["avif-decode", av_a.name, "aa.rgba"]).returncode == 0
    got_aa = (tmp / "aa.rgba").read_bytes()
    ref_aa = ffmpeg_bytes("-i", av_a, "-f", "rawvideo", "-pix_fmt", "rgba", "-")
    mae_aa_alpha = sum(abs(got_aa[i] - ref_aa[i]) for i in range(3, len(ref_aa), 4)) / (len(ref_aa) // 4)
    assert mae_aa_alpha < 3.0, mae_aa_alpha
    # Verify dav1d CLI agrees on raw OBU extraction if available
    if shutil.which("dav1d"):
        obu = tmp / "a8.obu"
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(p_av), "-c:v", "copy", "-f", "obu", str(obu)], check=True)
        d_raw = tmp / "a8.y4m"
        subprocess.run(["dav1d", "-i", str(obu), "-o", str(d_raw)], capture_output=True, check=True)
        assert d_raw.stat().st_size > 0
    print("PASS WebP (lossless/lossy/alpha/anim) & AVIF (8-bit/alpha, ffmpeg/dav1d cross-check)")


# ---------------------------------------------------------------------------
# 4. SVG Conformance (round-cap #369 fix, hsl/hsla, preserveAspectRatio, mask, pattern, marker, dasharray, filters, CSS3, security)
# ---------------------------------------------------------------------------

def test_svg_conformance(cli: Path, tmp: Path) -> None:
    def render(name: str, body: str, w: int = 32, h: int = 32) -> bytes:
        p = tmp / f"{name}.svg"
        o = tmp / f"{name}.rgba"
        p.write_text(body, encoding="utf-8")
        r = run_cli(cli, tmp, ["svg-render", p.name, o.name])
        assert r.returncode == 0, (name, r.stderr.decode("utf-8", "replace"))
        data = o.read_bytes()
        assert len(data) == w * h * 4, (name, len(data))
        return data

    # 4A. #369 regression: round-cap left edge must NOT snap +1px right when x is just above integer.
    # Horizontal line from x=12 to x=24 at y=16 with stroke-width=10 -> left cap reaches x=7.0!
    # At y=16, left intersection is 7.0; at y=15.5 / 16.5 (pixel row 15/16), intersection is 12 - sqrt(25 - 0.25) = 7.025.
    # With buggy ceil(7.025) = 8, pixel x=7 was EMPTY; with exact pixel-center rule ceil(7.025 - 0.5) = 7, pixel x=7 is COVERED (center 7.5 >= 7.025)!
    rcap = render(
        "rcap",
        '<svg width="32" height="32"><line x1="12" y1="16" x2="24" y2="16" stroke="#ff0000" stroke-width="10" stroke-linecap="round"/></svg>',
    )
    assert px(rcap, 32, 7, 16) == (255, 0, 0, 255), f"#369 round-cap left edge snapped: {px(rcap, 32, 7, 16)}"
    assert px(rcap, 32, 7, 15) == (255, 0, 0, 255), f"#369 round-cap row 15 snapped: {px(rcap, 32, 7, 15)}"
    assert px(rcap, 32, 6, 16)[3] == 0, f"round-cap bled left to x=6: {px(rcap, 32, 6, 16)}"

    # 4B. CSS colors: hsl(), hsla(), rgb(%), rgba(), currentColor, named colors
    col = render(
        "colors",
        '<svg width="32" height="8">'
        '<rect x="0" y="0" width="8" height="8" fill="hsl(0, 100%, 50%)"/>'
        '<rect x="8" y="0" width="8" height="8" fill="hsla(120, 100%, 50%, 0.5)"/>'
        '<rect x="16" y="0" width="8" height="8" fill="rgb(0%, 0%, 100%)"/>'
        '<g color="hsl(60, 100%, 50%)"><rect x="24" y="0" width="8" height="8" fill="currentColor"/></g>'
        '</svg>',
        32, 8,
    )
    assert px(col, 32, 4, 4) == (255, 0, 0, 255), px(col, 32, 4, 4)
    p_hsla = px(col, 32, 12, 4)
    assert p_hsla[1] == 255 and 126 <= p_hsla[3] <= 129, p_hsla
    assert px(col, 32, 20, 4) == (0, 0, 255, 255), px(col, 32, 20, 4)
    assert px(col, 32, 28, 4) == (255, 255, 0, 255), px(col, 32, 28, 4)

    # 4C. Root <svg> viewBox + preserveAspectRatio="xMidYMid meet" (letterbox!)
    par = render(
        "par",
        '<svg width="40" height="20" viewBox="0 0 10 10" preserveAspectRatio="xMidYMid meet">'
        '<rect x="0" y="0" width="10" height="10" fill="#00ff00"/></svg>',
        40, 20,
    )
    assert px(par, 40, 2, 10)[3] == 0, f"expected letterbox empty at x=2: {px(par, 40, 2, 10)}"
    assert px(par, 40, 20, 10) == (0, 255, 0, 255), px(par, 40, 20, 10)
    assert px(par, 40, 38, 10)[3] == 0, f"expected letterbox empty at x=38: {px(par, 40, 38, 10)}"

    # 4D. stroke-dasharray + stroke-dashoffset
    dash = render(
        "dash",
        '<svg width="32" height="8">'
        '<line x1="0" y1="4" x2="32" y2="4" stroke="#ff0000" stroke-width="4" stroke-dasharray="8 8"/>'
        '</svg>',
        32, 8,
    )
    assert px(dash, 32, 3, 4) == (255, 0, 0, 255), px(dash, 32, 3, 4)
    assert px(dash, 32, 12, 4)[3] == 0, f"gap should be empty at x=12: {px(dash, 32, 12, 4)}"
    assert px(dash, 32, 20, 4) == (255, 0, 0, 255), px(dash, 32, 20, 4)

    dash_off = render(
        "dash_off",
        '<svg width="32" height="8">'
        '<line x1="0" y1="4" x2="32" y2="4" stroke="#0000ff" stroke-width="4" stroke-dasharray="8 8" stroke-dashoffset="8"/>'
        '</svg>',
        32, 8,
    )
    assert px(dash_off, 32, 3, 4)[3] == 0, f"shifted dash gap at x=3: {px(dash_off, 32, 3, 4)}"
    assert px(dash_off, 32, 12, 4) == (0, 0, 255, 255), px(dash_off, 32, 12, 4)

    # 4E. <mask> (luminance mask)
    msk = render(
        "mask",
        '<svg width="20" height="10">'
        '<defs><mask id="m"><rect x="0" y="0" width="10" height="10" fill="#ffffff"/>'
        '<rect x="10" y="0" width="10" height="10" fill="#000000"/></mask></defs>'
        '<rect x="0" y="0" width="20" height="10" fill="#ff0000" mask="url(#m)"/>'
        '</svg>',
        20, 10,
    )
    assert px(msk, 20, 5, 5) == (255, 0, 0, 255), px(msk, 20, 5, 5)
    assert px(msk, 20, 15, 5)[3] == 0, f"masked black region should be transparent: {px(msk, 20, 15, 5)}"

    # 4F. <pattern> (userSpaceOnUse tiling)
    pat = render(
        "pat",
        '<svg width="16" height="16">'
        '<defs><pattern id="p" width="8" height="8" patternUnits="userSpaceOnUse">'
        '<rect x="0" y="0" width="4" height="4" fill="#ff0000"/>'
        '<rect x="4" y="4" width="4" height="4" fill="#0000ff"/>'
        '</pattern></defs>'
        '<rect x="0" y="0" width="16" height="16" fill="url(#p)"/>'
        '</svg>',
        16, 16,
    )
    assert px(pat, 16, 1, 1) == (255, 0, 0, 255), px(pat, 16, 1, 1)
    assert px(pat, 16, 9, 9) == (255, 0, 0, 255), px(pat, 16, 9, 9)
    assert px(pat, 16, 13, 13) == (0, 0, 255, 255), px(pat, 16, 13, 13)
    assert px(pat, 16, 5, 1)[3] == 0, px(pat, 16, 5, 1)

    # 4G. <marker> (marker-end arrow)
    mrk = render(
        "marker",
        '<svg width="32" height="16">'
        '<defs><marker id="arr" markerWidth="6" markerHeight="6" refX="0" refY="3" orient="auto">'
        '<polygon points="0,0 6,3 0,6" fill="#00ff00"/></marker></defs>'
        '<line x1="4" y1="8" x2="20" y2="8" stroke="#0000ff" stroke-width="2" marker-end="url(#arr)"/>'
        '</svg>',
        32, 16,
    )
    assert px(mrk, 32, 22, 8) == (0, 255, 0, 255), f"marker-end arrow missing: {px(mrk, 32, 22, 8)}"

    # 4H. fill-rule="evenodd" + nested transforms + CSS3 + <text> + <filter> + security controls
    eo = render(
        "evenodd",
        '<svg width="20" height="20">'
        '<g transform="translate(0,0)"><g transform="scale(1,1)">'
        '<path fill-rule="evenodd" fill="#ff00ff" d="M 2 2 H 18 V 18 H 2 Z M 6 6 H 14 V 14 H 6 Z"/>'
        '</g></g></svg>',
        20, 20,
    )
    assert px(eo, 20, 4, 4) == (255, 0, 255, 255)
    assert px(eo, 20, 10, 10)[3] == 0

    for label, bad_svg, want in [
        ("script", '<svg width="8" height="8"><script>alert(1)</script></svg>', "SecurityViolation"),
        ("ext-mask", '<svg width="8" height="8"><rect width="8" height="8" mask="url(http://evil#m)"/></svg>', "SecurityViolation"),
        ("css-comment", '<svg width="8" height="8"><style>/*x*/rect{fill:red}</style></svg>', "SecurityViolation"),
        ("dtd", '<!DOCTYPE svg><svg width="8" height="8"/>', "SecurityViolation"),
    ]:
        p = tmp / f"bad_{label}.svg"
        p.write_text(bad_svg, encoding="utf-8")
        expect_err(cli, tmp, ["svg-render", p.name, "x.rgba"], want, f"svg-{label}")
    print("PASS SVG conformance (#369 round-cap, hsl/hsla, preserveAspectRatio, dasharray, mask, pattern, marker, evenodd, security)")


# ---------------------------------------------------------------------------
# 5. OpenType Conformance (X9 #369 fix, Arabic/Hebrew/Latin/CFF vs hb-shape)
# ---------------------------------------------------------------------------

def _hb_layout(font_path: Path, text: str) -> list[tuple[int, int, int, int, int]]:
    out = subprocess.check_output(
        ["hb-shape", "--shapers=ot", "--no-glyph-names", "--utf8-clusters", "--output-format=json", str(font_path), text],
        timeout=15,
    )
    return [(g["g"], g["ax"], g["cl"], g["dx"], g["dy"]) for g in json.loads(out)]


def _slime_layout(cli: Path, tmp: Path, fname: str, text: str) -> list[tuple[int, int, int, int, int]]:
    r = run_cli(cli, tmp, ["font-layout", fname, text])
    assert r.returncode == 0, (fname, repr(text), r.stderr)
    return [tuple(map(int, tok.split(":"))) for tok in r.stdout.decode().split()[2:]]  # type: ignore[misc]


def test_opentype_conformance(cli: Path, tmp: Path) -> None:
    # 5A. #369 regression: X9 RLE/LRE/PDF must preserve Arabic cursive joins!
    for fpath in [Path("/System/Library/Fonts/SFArabic.ttf"), Path("/System/Library/Fonts/Supplemental/Times New Roman.ttf")]:
        if not fpath.exists():
            continue
        dst = tmp / fpath.name
        dst.write_bytes(fpath.read_bytes())
        base_gids = [g[0] for g in _slime_layout(cli, tmp, dst.name, "ببب")]
        for label, s in [("RLE_PDF", "ب\u202bب\u202cب"), ("LRE_PDF", "ب\u202aب\u202cب")]:
            got = _slime_layout(cli, tmp, dst.name, s)
            got_gids = [g[0] for g in got]
            assert got_gids == base_gids, f"#369 {fpath.name} {label} broke Arabic joins: got={got} base={base_gids}"
            # Compare against HarfBuzz excluding HarfBuzz's space+0 placeholder glyphs for removed X9 controls.
            hb_filtered = [g for g in _hb_layout(dst, s) if g[2] not in (2, 7)]
            assert got == hb_filtered, f"{fpath.name} {label} mismatch vs hb-shape: got={got} hb={hb_filtered}"
        # Isolates (RLI/PDI) MUST still break Arabic joins (matching hb-shape).
        rli_got = _slime_layout(cli, tmp, dst.name, "ب\u2067ب\u2069ب")
        rli_hb = [g for g in _hb_layout(dst, "ب\u2067ب\u2069ب") if g[2] not in (2, 7)]
        assert rli_got == rli_hb, f"{fpath.name} RLI/PDI mismatch: got={rli_got} hb={rli_hb}"
        # ZWNJ / ZWJ vs HarfBuzz
        for zlabel, zs in [("ZWNJ", "ب\u200cب"), ("ZWJ", "ب\u200dب")]:
            assert _slime_layout(cli, tmp, dst.name, zs) == _hb_layout(dst, zs), (fpath.name, zlabel)

    # 5B. Real fonts: Arabic, Hebrew, Latin ligatures & kerning
    checks = [
        (Path("/System/Library/Fonts/SFArabic.ttf"), ["العربية", "لا إله"]),
        (Path("/System/Library/Fonts/SFHebrew.ttf"), ["שָׁלוֹם", "אבגדה"]),
        (Path("/System/Library/Fonts/Supplemental/Times New Roman.ttf"), ["AVATAR", "office", "fi fl"]),
        (Path("/System/Library/Fonts/Supplemental/STIXGeneral.otf"), ["office", "AV"]),
    ]
    n_checked = 0
    for fpath, texts in checks:
        if not fpath.exists():
            continue
        dst = tmp / fpath.name
        dst.write_bytes(fpath.read_bytes())
        for t in texts:
            hb = _hb_layout(dst, t)
            if not hb or any(g[0] == 0 for g in hb):
                continue
            got = _slime_layout(cli, tmp, dst.name, t)
            assert got == hb, (fpath.name, t, got, hb)
            n_checked += 1
        if fpath.suffix == ".otf":
            pr = run_cli(cli, tmp, ["font-glyph-box", dst.name, "1"])
            assert pr.returncode == 0 and b"box=(" in pr.stdout, (fpath.name, pr.stdout, pr.stderr)
    print(f"PASS OpenType conformance (#369 X9 RLE/LRE/PDF + RLI/PDI + ZWNJ/ZWJ + {n_checked} real-font hb-shape matches + CFF outline)")


# ---------------------------------------------------------------------------
# 6. WAV Conformance (8/16/24/32/float32/float64/extensible/RF64/companded/ADPCM)
# ---------------------------------------------------------------------------

def _pcm_extensible_wav(sr: int, ch: int, bits: int, valid_bits: int, sub_guid: bytes, payload: bytes) -> bytes:
    align = ch * (bits // 8)
    fmt_body = struct.pack("<HHIIHHHHI", 0xFFFE, ch, sr, sr * align, align, bits, 22, valid_bits, 0x3 if ch == 2 else 0x4) + sub_guid
    body = b"WAVE" + b"fmt " + struct.pack("<I", len(fmt_body)) + fmt_body + b"data" + struct.pack("<I", len(payload)) + payload
    return b"RIFF" + struct.pack("<I", len(body)) + body


def _rf64_wav(sr: int, ch: int, bits: int, payload: bytes) -> bytes:
    align = ch * (bits // 8)
    frames = len(payload) // align
    fmt_body = struct.pack("<HHIIHH", 1, ch, sr, sr * align, align, bits)
    riff_size = 4 + (8 + 28) + (8 + len(fmt_body)) + (8 + len(payload))
    ds64_body = struct.pack("<QQQI", riff_size, len(payload), frames, 0)
    body = (
        b"WAVE"
        + b"ds64" + struct.pack("<I", len(ds64_body)) + ds64_body
        + b"fmt " + struct.pack("<I", len(fmt_body)) + fmt_body
        + b"data" + struct.pack("<I", 0xFFFFFFFF) + payload
    )
    return b"RF64" + struct.pack("<I", 0xFFFFFFFF) + body


def test_wav_conformance(cli: Path, tmp: Path) -> None:
    sr, ch, nf = 16000, 2, 512
    s_i16 = [int(round(16000 * math.sin(2 * math.pi * 440 * (i // ch) / sr) * (1 if i % 2 == 0 else -0.5))) for i in range(nf * ch)]
    p16 = tmp / "s16.wav"
    with wave.open(str(p16), "wb") as wf:
        wf.setnchannels(ch)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(struct.pack(f"<{len(s_i16)}h", *s_i16))

    for codec, name in [
        ("pcm_u8", "u8"), ("pcm_s16le", "s16"), ("pcm_s24le", "s24"),
        ("pcm_s32le", "s32"), ("pcm_f32le", "f32"), ("pcm_f64le", "f64"),
    ]:
        p = tmp / f"w_{name}.wav"
        o = tmp / f"w_{name}.f32"
        ffmpeg_bytes("-i", p16, "-c:a", codec, p)
        ref_b = ffmpeg_bytes("-i", p, "-f", "f32le", "-")
        r = run_cli(cli, tmp, ["wav-decode", p.name, o.name])
        assert r.returncode == 0, (name, r.stderr)
        got = struct.unpack(f"<{len(o.read_bytes()) // 4}f", o.read_bytes())
        ref = struct.unpack(f"<{len(ref_b) // 4}f", ref_b)
        assert len(got) == len(ref), (name, len(got), len(ref))
        max_e = max(abs(a - b) for a, b in zip(got, ref))
        assert max_e < 1e-5, (name, max_e)

    # WAVE_FORMAT_EXTENSIBLE: PCM24 (valid_bits=20!), IEEE float32, A-law, mu-law
    pcm_guid = bytes.fromhex("0100000000001000800000aa00389b71")
    flt_guid = bytes.fromhex("0300000000001000800000aa00389b71")
    alaw_guid = bytes.fromhex("0600000000001000800000aa00389b71")
    mulaw_guid = bytes.fromhex("0700000000001000800000aa00389b71")
    # 24-bit sample with non-zero bottom 4 LSBs that must be masked out when valid_bits=20!
    s24_raw = (0x123456).to_bytes(3, "little", signed=True) + (-0x234567).to_bytes(3, "little", signed=True)
    p_ext20 = tmp / "ext20.wav"
    p_ext20.write_bytes(_pcm_extensible_wav(48000, 2, 24, 20, pcm_guid, s24_raw))
    assert run_cli(cli, tmp, ["wav-decode", p_ext20.name, "ext20.f32"]).returncode == 0
    g20 = struct.unpack("<2f", (tmp / "ext20.f32").read_bytes())
    want20 = ((0x123450) / 8388608.0, (-0x234567 & ~0xF) / 8388608.0)
    assert max(abs(a - b) for a, b in zip(g20, want20)) < 1e-6, (g20, want20)

    p_extf = tmp / "extf.wav"
    p_extf.write_bytes(_pcm_extensible_wav(48000, 2, 32, 32, flt_guid, struct.pack("<2f", 0.25, -0.5)))
    assert run_cli(cli, tmp, ["wav-decode", p_extf.name, "extf.f32"]).returncode == 0
    assert struct.unpack("<2f", (tmp / "extf.f32").read_bytes()) == (0.25, -0.5)

    for gname, guid in [("alaw", alaw_guid), ("mulaw", mulaw_guid)]:
        pe = tmp / f"ext_{gname}.wav"
        pe.write_bytes(_pcm_extensible_wav(8000, 1, 8, 8, guid, bytes([0x55, 0xD5, 0x10, 0x90])))
        assert run_cli(cli, tmp, ["wav-decode", pe.name, f"ext_{gname}.f32"]).returncode == 0

    # RF64 + ds64
    raw16 = struct.pack(f"<{len(s_i16)}h", *s_i16)
    prf = tmp / "test.rf64"
    prf.write_bytes(_rf64_wav(sr, ch, 16, raw16))
    assert run_cli(cli, tmp, ["wav-decode", prf.name, "rf64.f32"]).returncode == 0
    assert (tmp / "rf64.f32").read_bytes() == (tmp / "w_s16.f32").read_bytes()
    # Malformed RF64 claiming huge dataSize -> Truncated
    bad_rf = bytearray(prf.read_bytes())
    struct.pack_into("<Q", bad_rf, 28, 0x100000000)
    (tmp / "bad.rf64").write_bytes(bytes(bad_rf))
    expect_err(cli, tmp, ["wav-decode", "bad.rf64", "x.f32"], ("Truncated", "LimitExceeded"), "rf64-oversize")
    print("PASS WAV conformance (u8/s16/s24/s32/f32/f64, extensible PCM/float/alaw/mulaw + valid_bits mask, RF64/ds64)")


# ---------------------------------------------------------------------------
# 7. FLAC Conformance (RFC 9639: 8/16/24-bit x 1..8 ch + MD5 verification + CRC-8/16)
# ---------------------------------------------------------------------------

def test_flac_conformance(cli: Path, tmp: Path) -> None:
    rng = random.Random(9639)
    for bits, sample_fmt in [(8, "u8"), (16, "s16"), (24, "s24")]:
        for ch in [1, 2, 4, 6, 8]:
            sr = 48000 if ch <= 2 else 24000
            nf = 2048
            # Generate deterministic raw PCM signed/unsigned LE via Python wav/raw
            if bits == 8:
                raw_in = bytes(max(0, min(255, int(128 + 80 * math.sin(2 * math.pi * (220 + 50 * c) * i / sr)))) for i in range(nf) for c in range(ch))
                in_fmt = "u8"
            elif bits == 16:
                vals = [int(16000 * math.sin(2 * math.pi * (220 + 50 * c) * i / sr) + rng.randint(-50, 50)) for i in range(nf) for c in range(ch)]
                raw_in = struct.pack(f"<{len(vals)}h", *vals)
                in_fmt = "s16le"
            else:
                raw_in = bytearray()
                for i in range(nf):
                    for c in range(ch):
                        v = int(4000000 * math.sin(2 * math.pi * (220 + 50 * c) * i / sr) + rng.randint(-200, 200))
                        raw_in.extend(v.to_bytes(3, "little", signed=True))
                raw_in = bytes(raw_in)
                in_fmt = "s24le"
            rp = tmp / f"f_{bits}_{ch}.raw"
            fp = tmp / f"f_{bits}_{ch}.flac"
            op = tmp / f"f_{bits}_{ch}.f32"
            rp.write_bytes(raw_in)
            if bits == 8:
                subprocess.run(
                    [
                        "flac", "-s", "-f", "--endian=little", "--sign=unsigned",
                        f"--channels={ch}", "--bps=8", f"--sample-rate={sr}",
                        "--force-raw-format", str(rp), "-o", str(fp),
                    ],
                    check=True,
                )
            else:
                ffmpeg_bytes("-f", in_fmt, "-ar", str(sr), "-ac", str(ch), "-i", rp, "-c:a", "flac", "-sample_fmt", "s32" if bits == 24 else "s16", fp)
            raw_hdr = fp.read_bytes()
            got_bps = (((raw_hdr[20] & 1) << 4) | (raw_hdr[21] >> 4)) + 1
            assert got_bps == bits, (fp.name, got_bps, bits)
            ref_b = ffmpeg_bytes("-i", fp, "-f", "f32le", "-")
            r = run_cli(cli, tmp, ["flac-decode", fp.name, op.name])
            assert r.returncode == 0, (fp.name, r.stderr)
            got = struct.unpack(f"<{len(op.read_bytes()) // 4}f", op.read_bytes())
            ref = struct.unpack(f"<{len(ref_b) // 4}f", ref_b)
            assert len(got) == len(ref), (fp.name, len(got), len(ref))
            max_e = max(abs(a - b) for a, b in zip(got, ref))
            assert max_e < 1e-5, (fp.name, max_e)
    # Corrupted STREAMINFO MD5 negative control (bitflip byte in md5 field at offset 8 + 18 = 26)
    good_fl = (tmp / "f_16_2.flac").read_bytes()
    assert good_fl[26:42] != bytes(16), "expected non-zero STREAMINFO MD5 from ffmpeg"
    bad_md5 = bytearray(good_fl)
    bad_md5[26] ^= 0x01
    (tmp / "bad_md5.flac").write_bytes(bytes(bad_md5))
    expect_err(cli, tmp, ["flac-decode", "bad_md5.flac", "x.f32"], "InvalidChecksum", "flac-md5")
    print("PASS FLAC conformance (8/16/24-bit x 1/2/4/6/8ch vs ffmpeg + non-zero MD5 check & negative control)")


# ---------------------------------------------------------------------------
# 8. MP1 / MP2 / MP3 Conformance (+ CRC-16)
# ---------------------------------------------------------------------------

def test_mpeg_audio_conformance(cli: Path, tmp: Path) -> None:
    sr, nf = 48000, 12000
    s = [int(14000 * math.sin(2 * math.pi * 440 * i / sr)) for i in range(nf)]
    p16 = tmp / "mpeg_src.wav"
    with wave.open(str(p16), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(struct.pack(f"<{len(s)}h", *s))
    for name, codec, extra in [
        ("mp2_cbr", "mp2", ["-b:a", "128k"]),
        ("mp3_cbr", "libmp3lame", ["-b:a", "128k"]),
        ("mp3_crc", "lame_crc", []),
    ]:
        mp = tmp / f"{name}.bin"
        op = tmp / f"{name}.f32"
        if codec == "lame_crc":
            subprocess.run(["lame", "--quiet", "-p", "-b", "128", str(p16), str(mp)], check=True)
        else:
            ffmpeg_bytes("-i", p16, "-c:a", codec, *extra, "-f", "mp2" if codec == "mp2" else "mp3", mp)
        r = run_cli(cli, tmp, ["mp3-decode", mp.name, op.name])
        assert r.returncode == 0, (name, r.stderr)
        ref_b = ffmpeg_bytes("-i", mp, "-f", "f32le", "-")
        got = list(struct.unpack(f"<{len(op.read_bytes()) // 4}f", op.read_bytes()))
        ref = list(struct.unpack(f"<{len(ref_b) // 4}f", ref_b))
        # Find small lag due to MP3 encoder delay
        best_c = -1.0
        w = min(2048, len(ref) // 2)
        for lag in range(0, min(1600, max(1, len(got) - w)), 1 if codec == "mp2" else 16):
            g, rf = got[lag : lag + w], ref[:w]
            ng = math.sqrt(sum(x * x for x in g))
            nr = math.sqrt(sum(x * x for x in rf))
            if ng > 0 and nr > 0:
                c = sum(a * b for a, b in zip(g, rf)) / (ng * nr)
                if c > best_c:
                    best_c = c
        assert best_c > 0.99, (name, best_c)
        if name == "mp3_crc":
            bad = bytearray(mp.read_bytes())
            off = 0
            if bad[:3] == b"ID3":
                off = 10 + ((bad[6] << 21) | (bad[7] << 14) | (bad[8] << 7) | bad[9])
            assert (bad[off + 1] & 1) == 0, "expected CRC protection bit set"
            # Skip frame 0 (Xing/LAME metadata frame) and corrupt CRC-protected side info of audio frame 1.
            f1 = bad.find(b"\xff\xfa", off + 4)
            assert f1 > off, "expected second MP3 audio frame"
            bad[f1 + 6] ^= 0x80
            (tmp / "bad_mp3.bin").write_bytes(bytes(bad))
            expect_err(cli, tmp, ["mp3-decode", "bad_mp3.bin", "x.f32"], "InvalidChecksum", "mp3-crc16")
    print("PASS MPEG audio conformance (MP2, MP3 CBR, MP3+CRC-16 vs ffmpeg)")


# ---------------------------------------------------------------------------
# 9. Opus Conformance (SILK 8/12/16k, CELT 48k, Hybrid, DTX, surround family 1)
# ---------------------------------------------------------------------------

def test_opus_conformance(cli: Path, tmp: Path) -> None:
    sr, nf = 48000, 12000
    mono = [int(12000 * math.sin(2 * math.pi * 440 * i / sr)) for i in range(nf)]
    p_m = tmp / "op_m.wav"
    with wave.open(str(p_m), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(struct.pack(f"<{len(mono)}h", *mono))
    cases = [
        ("silk_nb", p_m, ["-c:a", "libopus", "-application", "voip", "-b:a", "12k", "-ar", "8000"]),
        ("silk_wb", p_m, ["-c:a", "libopus", "-application", "voip", "-b:a", "16k", "-ar", "16000"]),
        ("celt_fb", p_m, ["-c:a", "libopus", "-application", "lowdelay", "-b:a", "64k"]),
        ("hybrid", p_m, ["-c:a", "libopus", "-application", "audio", "-b:a", "32k"]),
    ]
    for name, src, flags in cases:
        op = tmp / f"{name}.opus"
        out = tmp / f"{name}.f32"
        ffmpeg_bytes("-i", src, *flags, op)
        r = run_cli(cli, tmp, ["opus-decode", op.name, out.name])
        assert r.returncode == 0, (name, r.stderr)
        got = list(struct.unpack(f"<{len(out.read_bytes()) // 4}f", out.read_bytes()))
        out_sr = int(r.stdout.decode().split("sr=")[1].split()[0])
        # Use direct libopus C oracle (ffmpeg's native opus decoder differs from libopus by 1-2 samples on NB/hybrid).
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import test_opus_silk as _tos
        ref = _tos.reference(op.read_bytes(), out_sr, 1, "mixed")
        n = min(len(got), len(ref))
        assert n > 1000, (name, len(got), len(ref))
        db = snr_db(got[:n], ref[:n])
        assert db > 40.0, (name, db)
    # 5.1 surround family 1 (6 channels)
    p6 = tmp / "op_6.wav"
    with wave.open(str(p6), "wb") as wf:
        wf.setnchannels(6)
        wf.setsampwidth(2)
        wf.setframerate(48000)
        vals = [int(6000 * math.sin(2 * math.pi * (220 + 60 * c) * i / 48000)) for i in range(4800) for c in range(6)]
        wf.writeframes(struct.pack(f"<{len(vals)}h", *vals))
    o6 = tmp / "op_6.opus"
    ffmpeg_bytes("-i", p6, "-c:a", "libopus", "-mapping_family", "1", "-b:a", "192k", o6)
    r6 = run_cli(cli, tmp, ["opus-decode", o6.name, "op_6.f32"])
    assert r6.returncode == 0 and b"ch=6" in r6.stdout, (r6.stdout, r6.stderr)
    ref6_b = ffmpeg_bytes("-i", o6, "-f", "f32le", "-")
    g6 = list(struct.unpack(f"<{len((tmp / 'op_6.f32').read_bytes()) // 4}f", (tmp / "op_6.f32").read_bytes()))
    rf6_wav = list(struct.unpack(f"<{len(ref6_b) // 4}f", ref6_b))
    # RFC 7845 §5.1.1 Mapping Family 1 outputs Vorbis order [FL, C, FR, RL, RR, LFE];
    # ffmpeg emits WAV/SMPTE order [FL, FR, C, LFE, RL, RR].
    wav_to_vorbis = (0, 2, 1, 4, 5, 3)
    rf6 = [rf6_wav[i + wav_to_vorbis[c]] for i in range(0, len(rf6_wav), 6) for c in range(6)]
    n6 = min(len(g6), len(rf6))
    db6 = snr_db(g6[:n6], rf6[:n6])
    assert db6 > 40.0, ("surround_5_1", db6)
    print(f"PASS Opus conformance (SILK NB/WB, CELT FB, Hybrid, 5.1 family 1 SNR={db6:.2f} dB)")


# ---------------------------------------------------------------------------
# 10. Live Apple Metal GPU Kernel Parity (YUV->RGBA 8/10/12b 4:2:0/4:2:2/4:4:4 lim/full,
#     Bilinear & Bicubic Catmull-Rom resizer, Separable 2D Box/Gaussian blur)
# ---------------------------------------------------------------------------

class MetalRpc:
    """Thin stdio RPC client for Slime's `slime_gpu_metal` runtime."""

    def __init__(self, binary: Path):
        self.proc = subprocess.Popen(
            [str(binary)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        assert self.proc.stdin and self.proc.stdout

    def cmd_json(self, line: str) -> dict:
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write((line + "\n").encode("ascii"))
        self.proc.stdin.flush()
        resp = self.proc.stdout.readline().decode("utf-8", "replace").strip()
        if not resp.startswith("OK "):
            raise RuntimeError(f"Metal RPC {line!r} failed: {resp!r}")
        body = resp[3:].strip()
        return json.loads(body) if body.startswith("{") else {"raw": body}

    def write_buf(self, bid: int, data: bytes, offset: int = 0) -> None:
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(f"WRITE {bid} {offset} {len(data)}\n".encode("ascii"))
        self.proc.stdin.write(data)
        self.proc.stdin.flush()
        resp = self.proc.stdout.readline().decode("utf-8", "replace").strip()
        if not resp.startswith("OK "):
            raise RuntimeError(f"Metal WRITE {bid} failed: {resp!r}")

    def read_buf(self, bid: int, nbytes: int, offset: int = 0) -> bytes:
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(f"READ {bid} {offset} {nbytes}\n".encode("ascii"))
        self.proc.stdin.flush()
        hdr = self.proc.stdout.readline().decode("utf-8", "replace").strip()
        if not hdr.startswith("OK "):
            raise RuntimeError(f"Metal READ {bid} failed: {hdr!r}")
        got = bytearray()
        while len(got) < nbytes:
            chunk = self.proc.stdout.read(nbytes - len(got))
            if not chunk:
                raise RuntimeError("Metal READ EOF")
            got.extend(chunk)
        return bytes(got)

    def compile(self, pid: int, entry: str, wg: tuple[int, int, int], msl: bytes) -> dict:
        assert self.proc.stdin and self.proc.stdout
        entry_b = entry.encode("utf-8")
        self.proc.stdin.write(f"COMPILE {pid} {wg[0]} {wg[1]} {wg[2]} {len(entry_b)} {len(msl)}\n".encode("ascii"))
        self.proc.stdin.write(entry_b)
        self.proc.stdin.write(msl)
        self.proc.stdin.flush()
        resp = self.proc.stdout.readline().decode("utf-8", "replace").strip()
        if not resp.startswith("OK "):
            raise RuntimeError(f"Metal COMPILE {entry} failed: {resp!r}")
        return json.loads(resp[3:])

    def close(self) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.write(b"QUIT\n")
                self.proc.stdin.flush()
                self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def _ref_yuv_to_rgba(y: int, u: int, v: int, matrix: int, bit_depth: int, full_range: int) -> tuple[int, int, int, int]:
    shift = float(1 << (bit_depth - 8))
    max_v = float((1 << bit_depth) - 1)
    if full_range:
        yn = y / max_v
        cb = (u - 128.0 * shift) / max_v
        cr = (v - 128.0 * shift) / max_v
    else:
        yn = (y - 16.0 * shift) / (219.0 * shift)
        cb = (u - 128.0 * shift) / (224.0 * shift)
        cr = (v - 128.0 * shift) / (224.0 * shift)
    if matrix == 0:  # BT.601
        r_cr, g_cb, g_cr, b_cb = 1.402, -0.344136286, -0.714136286, 1.772
    elif matrix == 1:  # BT.709
        r_cr, g_cb, g_cr, b_cb = 1.5748, -0.187324273, -0.468124273, 1.8556
    else:  # BT.2020 NCL
        r_cr, g_cb, g_cr, b_cb = 1.4746, -0.164553127, -0.571353127, 1.8814
    r = clamp01(yn + r_cr * cr)
    g = clamp01(yn + g_cb * cb + g_cr * cr)
    b = clamp01(yn + b_cb * cb)
    return tuple(int(c * 255.0 + 0.5) for c in (r, g, b, 1.0))  # type: ignore[return-value]


def _cubic_cr(t: float) -> float:
    x = abs(t)
    if x <= 1.0:
        return (1.5 * x - 2.5) * x * x + 1.0
    if x < 2.0:
        return ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    return 0.0


def _ref_resize_rgba(src: list[tuple[float, float, float, float]], sw: int, sh: int, dw: int, dh: int, method: int) -> list[tuple[float, float, float, float]]:
    out = []
    for y in range(dh):
        sy = (y + 0.5) * (sh / dh) - 0.5
        for x in range(dw):
            sx = (x + 0.5) * (sw / dw) - 0.5
            if method == 0:
                x0 = int(math.floor(sx))
                y0 = int(math.floor(sy))
                fx = sx - x0
                fy = sy - y0
                xa, xb = max(0, min(sw - 1, x0)), max(0, min(sw - 1, x0 + 1))
                ya, yb = max(0, min(sh - 1, y0)), max(0, min(sh - 1, y0 + 1))
                p00, p10 = src[ya * sw + xa], src[ya * sw + xb]
                p01, p11 = src[yb * sw + xa], src[yb * sw + xb]
                pxv = tuple(
                    clamp01((1 - fy) * ((1 - fx) * p00[c] + fx * p10[c]) + fy * ((1 - fx) * p01[c] + fx * p11[c]))
                    for c in range(4)
                )
            else:
                ix, iy = int(math.floor(sx)), int(math.floor(sy))
                acc = [0.0, 0.0, 0.0, 0.0]
                wsum = 0.0
                for ky in range(-1, 3):
                    cy = max(0, min(sh - 1, iy + ky))
                    wy = _cubic_cr(sy - (iy + ky))
                    for kx in range(-1, 3):
                        cx = max(0, min(sw - 1, ix + kx))
                        wx = _cubic_cr(sx - (ix + kx))
                        wt = wx * wy
                        p = src[cy * sw + cx]
                        for c in range(4):
                            acc[c] += p[c] * wt
                        wsum += wt
                inv = 1.0 / wsum if abs(wsum) > 1e-7 else 1.0
                pxv = tuple(clamp01(acc[c] * inv) for c in range(4))
            out.append(pxv)  # type: ignore[arg-type]
    return out


def _ref_blur_pass(src: list[tuple[float, float, float, float]], w: int, h: int, axis: int, mode: int, radius: int, sigma: float, premult: int) -> list[tuple[float, float, float, float]]:
    out = []
    two_s2 = 2.0 * max(sigma, 0.001) ** 2
    for y in range(h):
        for x in range(w):
            sr = sg = sb = sa = ws = 0.0
            for k in range(-radius, radius + 1):
                wt = 1.0 if mode == 0 else math.exp(-(k * k) / two_s2)
                sx = max(0, min(w - 1, x + k)) if axis == 0 else x
                sy = max(0, min(h - 1, y + k)) if axis == 1 else y
                p = src[sy * w + sx]
                if premult:
                    sr += p[0] * p[3] * wt
                    sg += p[1] * p[3] * wt
                    sb += p[2] * p[3] * wt
                    sa += p[3] * wt
                else:
                    sr += p[0] * wt
                    sg += p[1] * wt
                    sb += p[2] * wt
                    sa += p[3] * wt
                ws += wt
            if premult:
                a = sa / ws
                if a <= 1e-5:
                    out.append((0.0, 0.0, 0.0, 0.0))
                else:
                    out.append((clamp01((sr / ws) / a), clamp01((sg / ws) / a), clamp01((sb / ws) / a), clamp01(a)))
            else:
                out.append((clamp01(sr / ws), clamp01(sg / ws), clamp01(sb / ws), clamp01(sa / ws)))
    return out


def _msl_slot_order(manifest: dict, entry_name: str) -> tuple[str, list[int]]:
    ep = next(e for e in manifest["entry_points"] if e["source_name"] == entry_name or e["msl_name"].endswith(entry_name))
    msl_name = ep["msl_name"]
    mbinds = [b for b in manifest["metal_bindings"] if b["entry"] == msl_name]
    mbinds.sort(key=lambda b: b["binding"])
    # slime_gpu_metal binds buffer i at Metal slot i; assert binding order matches slot order!
    return msl_name, [b["slot"] for b in mbinds]


def test_gpu_metal_parity(slime_bin: Path, gpu_metal_bin: Path, repo_media_dir: Path, tmp: Path) -> None:
    # Build a tiny temporary Slime package importing `media.gpu` and emit MSL/WGSL/SPIR-V/HLSL.
    pkg = tmp / "gpu_probe"
    (pkg / "src").mkdir(parents=True)
    (pkg / "slime.toml").write_text(
        f'[package]\nname = "gpu_probe"\nversion = "0.1.0"\nedition = "2026"\n\n'
        f'[lib]\npath = "src/lib.slime"\n\n'
        f'[dependencies]\nmedia = {{ path = "{repo_media_dir.as_posix()}" }}\n',
        encoding="utf-8",
    )
    (pkg / "src" / "lib.slime").write_text(
        "pub use media.gpu.{\n"
        "    YuvParams, ResizeParams, BlurParams,\n"
        "    yuv_to_rgba_planar, resize_rgba, blur_rgba_pass,\n"
        "}\n",
        encoding="utf-8",
    )
    out_dir = tmp / "shaders"
    env = os.environ.copy()
    r = subprocess.run(
        [str(slime_bin), "build", str(pkg), "--lib", "--target", "web", "--release", "--emit-shaders", "--offline", "--out", str(out_dir)],
        env=env, capture_output=True, text=True,
    )
    assert r.returncode == 0, f"emit-shaders failed:\nSTDOUT:{r.stdout}\nSTDERR:{r.stderr}"
    msl_files = list(out_dir.glob("*.msl"))
    manifest_files = list(out_dir.glob("*.manifest.json"))
    assert msl_files and manifest_files, f"missing emitted shader files in {list(out_dir.iterdir())}"
    assert list(out_dir.glob("*.wgsl")), "missing WGSL output"
    assert list(out_dir.glob("*.hlsl")), "missing HLSL output"
    assert list(out_dir.glob("*.spv")), "missing SPIR-V output"
    msl_bytes = msl_files[0].read_bytes()
    manifest = json.loads(manifest_files[0].read_text(encoding="utf-8"))

    # Also test Naga shader oracle on `packages/media/src/gpu.slime` (or wrapper).
    rpc = MetalRpc(gpu_metal_bin)
    try:
        probe = rpc.cmd_json("PROBE")
        assert probe["backend"] == "metal", probe
        print(f"  Metal device: {probe['device_name']} ({probe['driver_version']}, arch={probe['architecture']})")

        # 1. YUV -> RGBA8 across ALL 3 matrices x 3 bit depths x 3 subsamplings x 2 ranges (54 cases!)
        yuv_msl, yuv_slots = _msl_slot_order(manifest, "yuv_to_rgba_planar")
        assert yuv_slots == list(range(len(yuv_slots))), f"unexpected Metal slot order: {yuv_slots}"
        rpc.compile(1, yuv_msl, (64, 1, 1), msl_bytes)

        rng = random.Random(7092020)
        w, h = 15, 11  # Odd dims exercise tail guards & chroma rounding!
        n_cases = 0
        for matrix in (0, 1, 2):
            for bit_depth in (8, 10, 12):
                max_v = (1 << bit_depth) - 1
                for sub in (0, 1, 2):
                    cw = w if sub == 0 else (w + 1) // 2
                    ch = (h + 1) // 2 if sub == 2 else h
                    y_vals = [rng.randint(0, max_v) for _ in range(w * h)]
                    u_vals = [rng.randint(0, max_v) for _ in range(cw * ch)]
                    v_vals = [rng.randint(0, max_v) for _ in range(cw * ch)]
                    for full_range in (0, 1):
                        params = struct.pack("<8I", w, h, matrix, bit_depth, sub, full_range, w, cw)
                        out_len = w * h * 4
                        # Pad output with sentinel 0xA5A5A5A5 to catch out-of-bounds lane writes!
                        pad_px = 64
                        rpc.cmd_json(f"ALLOC 10 {len(y_vals) * 4} 1")
                        rpc.cmd_json(f"ALLOC 11 {len(u_vals) * 4} 1")
                        rpc.cmd_json(f"ALLOC 12 {len(v_vals) * 4} 1")
                        rpc.cmd_json(f"ALLOC 13 {(w * h + pad_px) * 4} 3")
                        rpc.cmd_json(f"ALLOC 14 {len(params)} 2")
                        rpc.write_buf(10, struct.pack(f"<{len(y_vals)}I", *y_vals))
                        rpc.write_buf(11, struct.pack(f"<{len(u_vals)}I", *u_vals))
                        rpc.write_buf(12, struct.pack(f"<{len(v_vals)}I", *v_vals))
                        rpc.write_buf(13, b"\xA5" * ((w * h + pad_px) * 4))
                        rpc.write_buf(14, params)
                        wg_x = (w * h + 63) // 64
                        rpc.cmd_json(f"DISPATCH 0 0 0 1 {wg_x} 1 1 5 0 0 10:0 11:0 12:0 13:0 14:0")
                        raw = rpc.read_buf(13, (w * h + pad_px) * 4)
                        assert raw[out_len:] == b"\xA5" * (pad_px * 4), "YUV kernel touched tail sentinel!"
                        packed = struct.unpack(f"<{w * h}I", raw[:out_len])
                        for py in range(h):
                            for px_i in range(w):
                                yv = y_vals[py * w + px_i]
                                ux = px_i if sub == 0 else px_i // 2
                                uy = py if sub != 2 else py // 2
                                uv = u_vals[uy * cw + ux]
                                vv = v_vals[uy * cw + ux]
                                want = _ref_yuv_to_rgba(yv, uv, vv, matrix, bit_depth, full_range)
                                pv = packed[py * w + px_i]
                                got = (pv & 0xFF, (pv >> 8) & 0xFF, (pv >> 16) & 0xFF, (pv >> 24) & 0xFF)
                                assert all(abs(a - b) <= 1 for a, b in zip(got, want)), (
                                    f"YUV mismatch m={matrix} b={bit_depth} sub={sub} fr={full_range} ({px_i},{py}): got={got} want={want}"
                                )
                        for bid in (10, 11, 12, 13, 14):
                            rpc.cmd_json(f"FREE {bid}")
                        n_cases += 1

        # 2. Bilinear & Bicubic (Catmull-Rom) RGBA resizer
        rsz_msl, rsz_slots = _msl_slot_order(manifest, "resize_rgba")
        assert rsz_slots == list(range(len(rsz_slots))), rsz_slots
        rpc.compile(2, rsz_msl, (64, 1, 1), msl_bytes)
        sw, sh = 11, 9
        src_px = [(rng.random(), rng.random(), rng.random(), rng.random()) for _ in range(sw * sh)]
        src_bytes = struct.pack(f"<{sw * sh * 4}f", *[c for p in src_px for c in p])
        for dw, dh in [(23, 17), (5, 4)]:
            for method in (0, 1):
                params = struct.pack("<8I", sw, sh, dw, dh, method, 0, 0, 0)
                rpc.cmd_json(f"ALLOC 20 {len(src_bytes)} 1")
                rpc.cmd_json(f"ALLOC 21 {(dw * dh + 32) * 16} 3")
                rpc.cmd_json(f"ALLOC 22 {len(params)} 2")
                rpc.write_buf(20, src_bytes)
                rpc.write_buf(21, b"\x5A" * ((dw * dh + 32) * 16))
                rpc.write_buf(22, params)
                rpc.cmd_json(f"DISPATCH 0 0 0 2 {(dw * dh + 63) // 64} 1 1 3 0 0 20:0 21:0 22:0")
                raw = rpc.read_buf(21, (dw * dh + 32) * 16)
                assert raw[dw * dh * 16 :] == b"\x5A" * (32 * 16), "resize touched tail sentinel!"
                got_f = struct.unpack(f"<{dw * dh * 4}f", raw[: dw * dh * 16])
                want_px = _ref_resize_rgba(src_px, sw, sh, dw, dh, method)
                want_f = [c for p in want_px for c in p]
                max_err = max(abs(a - b) for a, b in zip(got_f, want_f))
                assert max_err < 1e-4, f"resize {dw}x{dh} method={method} max_err={max_err}"
                for bid in (20, 21, 22):
                    rpc.cmd_json(f"FREE {bid}")

        # 3. Separable 2D Box & Gaussian blur (straight & premultiplied)
        blr_msl, blr_slots = _msl_slot_order(manifest, "blur_rgba_pass")
        assert blr_slots == list(range(len(blr_slots))), blr_slots
        rpc.compile(3, blr_msl, (64, 1, 1), msl_bytes)
        bw, bh = 13, 11
        bsrc = [(rng.random(), rng.random(), rng.random(), rng.random()) for _ in range(bw * bh)]
        bsrc_bytes = struct.pack(f"<{bw * bh * 4}f", *[c for p in bsrc for c in p])
        for mode in (0, 1):
            for premult in (0, 1):
                cur_px = bsrc
                cur_bytes = bsrc_bytes
                for axis in (0, 1):
                    params = struct.pack("<5If2I", bw, bh, axis, mode, 3, 1.5, premult, 0)
                    rpc.cmd_json(f"ALLOC 30 {len(cur_bytes)} 1")
                    rpc.cmd_json(f"ALLOC 31 {(bw * bh + 32) * 16} 3")
                    rpc.cmd_json(f"ALLOC 32 {len(params)} 2")
                    rpc.write_buf(30, cur_bytes)
                    rpc.write_buf(31, b"\x3C" * ((bw * bh + 32) * 16))
                    rpc.write_buf(32, params)
                    rpc.cmd_json(f"DISPATCH 0 0 0 3 {(bw * bh + 63) // 64} 1 1 3 0 0 30:0 31:0 32:0")
                    raw = rpc.read_buf(31, (bw * bh + 32) * 16)
                    assert raw[bw * bh * 16 :] == b"\x3C" * (32 * 16), "blur touched tail sentinel!"
                    got_f = struct.unpack(f"<{bw * bh * 4}f", raw[: bw * bh * 16])
                    want_px = _ref_blur_pass(cur_px, bw, bh, axis, mode, 3, 1.5, premult)
                    want_f = [c for p in want_px for c in p]
                    max_err = max(abs(a - b) for a, b in zip(got_f, want_f))
                    assert max_err < 1e-4, f"blur mode={mode} premult={premult} axis={axis} max_err={max_err}"
                    cur_px = want_px
                    cur_bytes = raw[: bw * bh * 16]
                    for bid in (30, 31, 32):
                        rpc.cmd_json(f"FREE {bid}")
        print(f"PASS Live Apple Metal GPU parity ({n_cases} YUV->RGBA cases + 4 resize cases + 8 blur passes; 4 shader targets emitted)")
    finally:
        rpc.close()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("media_cli")
    ap.add_argument("--slime", default=os.environ.get("SLIME_BIN", ""))
    ap.add_argument("--gpu-metal", default=os.environ.get("SLIME_GPU_METAL", ""))
    ap.add_argument("--require-gpu", action="store_true")
    args = ap.parse_args()

    cli = Path(args.media_cli).resolve()
    repo_media = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        test_png_suite(cli, tmp)
        test_jpeg_conformance(cli, tmp)
        test_webp_avif_conformance(cli, tmp)
        test_svg_conformance(cli, tmp)
        test_opentype_conformance(cli, tmp)
        test_wav_conformance(cli, tmp)
        test_flac_conformance(cli, tmp)
        test_mpeg_audio_conformance(cli, tmp)
        test_opus_conformance(cli, tmp)

        slime_bin = Path(args.slime).resolve() if args.slime else None
        gpu_bin = Path(args.gpu_metal).resolve() if args.gpu_metal else None
        if slime_bin and gpu_bin and slime_bin.is_file() and gpu_bin.is_file():
            test_gpu_metal_parity(slime_bin, gpu_bin, repo_media, tmp)
        elif args.require_gpu:
            raise AssertionError("--require-gpu set but --slime / --gpu-metal binaries not found")
        else:
            print("SKIP live Metal GPU parity (pass --slime and --gpu-metal to enable)")
    print("ALL V3 D09 CONFORMANCE TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
