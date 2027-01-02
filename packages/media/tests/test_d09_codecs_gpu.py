#!/usr/bin/env python3
"""Focused verification suite for D09 media-codecs-gpu:
1. media.gpu (@cpu_gpu) wired into JPEG decode, WebP ANMF blend, SVG composite
2. WebP animated ANMF lossless decoder (VP8X + ANIM + ANMF + VP8L)
3. OpenType glyf Bezier 4x4 AA rasterizer, GSUB LookupType 1 (Fmt 1/2), GPOS LookupType 2 (Fmt 1)
4. SVG <linearGradient>, <radialGradient>, <text>, and url() security hardening
"""

from __future__ import annotations

import io
import os
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image


def run_cli(cli: str, cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([cli, *args], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def expect_err(cli: str, cwd: Path, args: list[str], want: str, label: str) -> None:
    r = run_cli(cli, cwd, args)
    err = r.stderr.decode("utf-8", "replace").strip()
    if r.returncode != 1 or want not in err:
        raise AssertionError(
            f"[{label}] expected rc=1 with {want!r}, got rc={r.returncode} out={r.stdout!r} err={err!r}"
        )


def px(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    o = (y * w + x) * 4
    return (buf[o], buf[o + 1], buf[o + 2], buf[o + 3])


def clamp01(v: float) -> float:
    return 0.0 if v < 0.0 else (1.0 if v > 1.0 else v)


def ref_composite_over(dst: tuple[int, int, int, int], src: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    dr, dg, db, da = [c / 255.0 for c in dst]
    sr, sg, sb, sa = [c / 255.0 for c in src]
    oa = sa + da * (1.0 - sa)
    if oa <= 1e-7:
        return (0, 0, 0, 0)
    inv = 1.0 - sa
    r = (sr * sa + dr * da * inv) / oa
    g = (sg * sa + dg * da * inv) / oa
    b = (sb * sa + db * da * inv) / oa
    return tuple(int(clamp01(c) * 255.0 + 0.5) for c in (r, g, b, oa))  # type: ignore[return-value]


def ref_jpeg_ycbcr(y: int, cb: int, cr: int, a: int = 255) -> tuple[int, int, int, int]:
    yf = y / 255.0
    cbf = (cb - 128) / 255.0
    crf = (cr - 128) / 255.0
    r = clamp01(yf + 1.402 * crf)
    g = clamp01(yf - 0.344136 * cbf - 0.714136 * crf)
    b = clamp01(yf + 1.772 * cbf)
    af = clamp01(a / 255.0)
    return tuple(int(c * 255.0 + 0.5) for c in (r, g, b, af))  # type: ignore[return-value]


def extract_vp8l_chunk(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    img.save(buf, format="WEBP", lossless=True, exact=True)
    raw = buf.getvalue()
    assert raw[:4] == b"RIFF" and raw[8:12] == b"WEBP"
    pos = 12
    while pos + 8 <= len(raw):
        tag = raw[pos : pos + 4]
        sz = struct.unpack_from("<I", raw, pos + 4)[0]
        if tag == b"VP8L":
            return raw[pos : pos + 8 + sz + (sz & 1)]
        pos += 8 + sz + (sz & 1)
    raise AssertionError("Pillow lossless WebP had no VP8L chunk")


def make_chunk(tag: bytes, payload: bytes) -> bytes:
    assert len(tag) == 4
    pad = b"\x00" if (len(payload) & 1) else b""
    return tag + struct.pack("<I", len(payload)) + payload + pad


def make_anim_webp(
    cw: int,
    ch: int,
    bg_bgra: tuple[int, int, int, int],
    frames: list[tuple[int, int, int, int, int, int, bytes]],
    vp8x_flags: int = 0x12,
) -> bytes:
    vp8x = make_chunk(
        b"VP8X",
        bytes([vp8x_flags, 0, 0, 0])
        + (cw - 1).to_bytes(3, "little")
        + (ch - 1).to_bytes(3, "little"),
    )
    anim = make_chunk(b"ANIM", bytes(bg_bgra) + struct.pack("<H", 0))
    body = bytearray(vp8x + anim)
    for fx, fy, fw, fh, dur_ms, flags, subchunk in frames:
        assert fx % 2 == 0 and fy % 2 == 0
        hdr = (
            (fx // 2).to_bytes(3, "little")
            + (fy // 2).to_bytes(3, "little")
            + (fw - 1).to_bytes(3, "little")
            + (fh - 1).to_bytes(3, "little")
            + dur_ms.to_bytes(3, "little")
            + bytes([flags])
        )
        body += make_chunk(b"ANMF", hdr + subchunk)
    return b"RIFF" + struct.pack("<I", 4 + len(body)) + b"WEBP" + bytes(body)


def test_gpu_parity(cli: str, tmp: Path) -> None:
    # 1. Exact Porter-Duff composite_over_u8 parity
    pairs = [
        ((0, 0, 0, 0), (0, 0, 0, 0)),
        ((60, 40, 20, 255), (0, 255, 0, 128)),
        ((200, 100, 50, 128), (10, 20, 240, 128)),
        ((255, 0, 0, 255), (0, 0, 255, 0)),
        ((0, 255, 0, 64), (255, 0, 0, 255)),
        ((10, 20, 30, 0), (200, 150, 100, 180)),
    ]
    comp_in = tmp / "comp.bin"
    comp_out = tmp / "comp.out"
    comp_in.write_bytes(b"".join(bytes(d + s) for d, s in pairs))
    r = run_cli(cli, tmp, ["gpu-composite", "comp.bin", "comp.out"])
    assert r.returncode == 0 and r.stdout.strip() == f"OK px={len(pairs)}".encode(), (r.stdout, r.stderr)
    got = comp_out.read_bytes()
    for i, (d, s) in enumerate(pairs):
        want = ref_composite_over(d, s)
        actual = tuple(got[i * 4 : i * 4 + 4])
        assert all(abs(a - w) <= 1 for a, w in zip(actual, want)), (i, actual, want)

    # 2. Exact packed YCbCr kernel parity
    samples = [
        (0, 128, 128),
        (255, 128, 128),
        (128, 128, 128),
        (76, 85, 255),
        (149, 43, 21),
        (29, 255, 107),
    ]
    ycbcr_in = tmp / "ycbcr.bin"
    ycbcr_out = tmp / "ycbcr.out"
    ycbcr_in.write_bytes(b"".join(bytes(t) for t in samples))
    r = run_cli(cli, tmp, ["gpu-ycbcr-packed", "ycbcr.bin", "ycbcr.out"])
    assert r.returncode == 0, (r.stdout, r.stderr)
    got_y = ycbcr_out.read_bytes()
    for i, (y, cb, cr) in enumerate(samples):
        want = ref_jpeg_ycbcr(y, cb, cr)
        actual = tuple(got_y[i * 4 : i * 4 + 4])
        assert actual == want, (i, actual, want)

    # 3. Real JPEG decode_jpeg vs decode_jpeg_with_gpu (4:4:4 and 4:2:0)
    img = Image.new("RGB", (17, 13))
    for y in range(13):
        for x in range(17):
            img.putpixel((x, y), (x * 15, y * 19, (x * 7 + y * 13) % 256))
    for label, sub in [("444", 0), ("420", 2)]:
        jpg = tmp / f"g_{label}.jpg"
        img.save(jpg, format="JPEG", quality=92, subsampling=sub)
        r_cpu = run_cli(cli, tmp, ["jpeg-decode", jpg.name, f"cpu_{label}.rgba"])
        r_gpu = run_cli(cli, tmp, ["jpeg-decode-gpu", jpg.name, f"gpu_{label}.rgba"])
        assert r_cpu.returncode == 0 and r_gpu.returncode == 0, (label, r_cpu.stderr, r_gpu.stderr)
        b_cpu = (tmp / f"cpu_{label}.rgba").read_bytes()
        b_gpu = (tmp / f"gpu_{label}.rgba").read_bytes()
        assert len(b_cpu) == len(b_gpu) == 17 * 13 * 4
        max_diff = max(abs(a - b) for a, b in zip(b_cpu, b_gpu))
        assert max_diff <= 1, f"JPEG {label} CPU vs GPU kernel max_diff={max_diff} > 1"

        # Verify decode_jpeg_with_gpu matches an exact uniform JPEG packed kernel output
    solid = Image.new("RGB", (8, 8), (128, 128, 128))
    solid_jpg = tmp / "solid.jpg"
    solid.save(solid_jpg, format="JPEG", quality=100, subsampling=0)
    r_sg = run_cli(cli, tmp, ["jpeg-decode-gpu", "solid.jpg", "solid_gpu.rgba"])
    assert r_sg.returncode == 0
    sg = (tmp / "solid_gpu.rgba").read_bytes()
    assert px(sg, 8, 4, 4) == ref_jpeg_ycbcr(128, 128, 128), px(sg, 8, 4, 4)


def test_webp_animation(cli: str, tmp: Path) -> None:
    red = Image.new("RGBA", (4, 4), (255, 0, 0, 255))
    green_semi = Image.new("RGBA", (2, 2), (0, 255, 0, 128))
    c_red = extract_vp8l_chunk(red)
    c_green = extract_vp8l_chunk(green_semi)

    # Frame 0: dispose_bg=1, no_blend=1; Frame 1: offset (2,2), blend over disposed bg
    bg_bgra = (20, 40, 60, 255)  # RGBA (60, 40, 20, 255)
    bg_rgba = (60, 40, 20, 255)
    anim1 = make_anim_webp(
        4,
        4,
        bg_bgra,
        [
            (0, 0, 4, 4, 120, 0x03, c_red),
            (2, 2, 2, 2, 250, 0x00, c_green),
        ],
    )
    (tmp / "anim1.webp").write_bytes(anim1)
    r = run_cli(cli, tmp, ["webp-anim", "anim1.webp", "anim1.raw"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK frames=2 4x4@120 4x4@250", (r.stdout, r.stderr)
    raw = (tmp / "anim1.raw").read_bytes()
    f0 = raw[: 4 * 4 * 4]
    f1 = raw[4 * 4 * 4 :]
    assert px(f0, 4, 0, 0) == (255, 0, 0, 255)
    assert px(f0, 4, 3, 3) == (255, 0, 0, 255)
    assert px(f1, 4, 0, 0) == bg_rgba, px(f1, 4, 0, 0)
    want_blend = ref_composite_over(bg_rgba, (0, 255, 0, 128))
    got_blend = px(f1, 4, 2, 2)
    assert all(abs(a - w) <= 1 for a, w in zip(got_blend, want_blend)), (got_blend, want_blend)

    # decode_webp returns frame 0 for animated lossless WebP
    r_d = run_cli(cli, tmp, ["webp-decode", "anim1.webp", "anim1_f0.raw"])
    assert r_d.returncode == 0 and (tmp / "anim1_f0.raw").read_bytes() == f0

    # Keep previous frame (dispose=0) with no_blend=1 (replace) vs no_blend=0 (alpha blend)
    anim_replace = make_anim_webp(
        4,
        4,
        bg_bgra,
        [
            (0, 0, 4, 4, 100, 0x02, c_red),
            (2, 2, 2, 2, 100, 0x02, c_green),
        ],
    )
    (tmp / "anim_rep.webp").write_bytes(anim_replace)
    r2 = run_cli(cli, tmp, ["webp-anim", "anim_rep.webp", "anim_rep.raw"])
    assert r2.returncode == 0, r2.stderr
    rf1 = (tmp / "anim_rep.raw").read_bytes()[64:]
    assert px(rf1, 4, 0, 0) == (255, 0, 0, 255)
    assert px(rf1, 4, 2, 2) == (0, 255, 0, 128)

    anim_blend = make_anim_webp(
        4,
        4,
        bg_bgra,
        [
            (0, 0, 4, 4, 100, 0x02, c_red),
            (2, 2, 2, 2, 100, 0x00, c_green),
        ],
    )
    (tmp / "anim_bl.webp").write_bytes(anim_blend)
    r3 = run_cli(cli, tmp, ["webp-anim", "anim_bl.webp", "anim_bl.raw"])
    assert r3.returncode == 0, r3.stderr
    bf1 = (tmp / "anim_bl.raw").read_bytes()[64:]
    assert px(bf1, 4, 0, 0) == (255, 0, 0, 255)
    want_rb = ref_composite_over((255, 0, 0, 255), (0, 255, 0, 128))
    assert all(abs(a - w) <= 1 for a, w in zip(px(bf1, 4, 2, 2), want_rb))

    # Negative controls: OOB frame rect, truncated ANMF, lossy VP8 subframe
    oob = make_anim_webp(4, 4, bg_bgra, [(2, 0, 4, 4, 50, 0x02, c_red)])
    (tmp / "anim_oob.webp").write_bytes(oob)
    expect_err(cli, tmp, ["webp-anim", "anim_oob.webp", "x.raw"], "InvalidDimensions", "webp-oob")

    bad_trunc = b"RIFF" + struct.pack("<I", 4 + 18 + 14 + 16) + b"WEBP"
    bad_trunc += make_chunk(b"VP8X", bytes([0x12, 0, 0, 0]) + (3).to_bytes(3, "little") + (3).to_bytes(3, "little"))
    bad_trunc += make_chunk(b"ANIM", bytes(bg_bgra) + struct.pack("<H", 0))
    bad_trunc += b"ANMF" + struct.pack("<I", 8) + b"\x00" * 8
    (tmp / "anim_trunc.webp").write_bytes(bad_trunc)
    expect_err(cli, tmp, ["webp-anim", "anim_trunc.webp", "x.raw"], "Truncated", "webp-trunc")

    # Wave 2D decodes real VP8 keyframes in ANMF frames; bogus all-zero VP8 payloads must fail magic validation.
    vp8_bad = make_anim_webp(4, 4, bg_bgra, [(0, 0, 4, 4, 50, 0x02, make_chunk(b"VP8 ", b"\x00" * 20))])
    (tmp / "anim_vp8.webp").write_bytes(vp8_bad)
    expect_err(cli, tmp, ["webp-anim", "anim_vp8.webp", "x.raw"], "InvalidMagic", "webp-vp8")


def make_simple_glyph(pts: list[tuple[int, int, bool]]) -> bytes:
    xs = [p[0] for p in pts]
    ys = [p[1] for p in pts]
    hdr = struct.pack(">hhhhh", 1, min(xs), min(ys), max(xs), max(ys))
    end_pts = struct.pack(">H", len(pts) - 1)
    instr_len = struct.pack(">H", 0)
    flags = bytes([0x01 if on else 0x00 for _, _, on in pts])
    dx_b = bytearray()
    dy_b = bytearray()
    px_prev = 0
    py_prev = 0
    for x, y, _ in pts:
        dx_b += struct.pack(">h", x - px_prev)
        dy_b += struct.pack(">h", y - py_prev)
        px_prev = x
        py_prev = y
    out = hdr + end_pts + instr_len + flags + bytes(dx_b) + bytes(dy_b)
    if len(out) & 1:
        out += b"\x00"
    return out


def make_ttf(tables: list[tuple[bytes, bytes]]) -> bytes:
    tables = sorted(tables, key=lambda t: t[0])
    out = bytearray(struct.pack(">IHHHH", 0x00010000, len(tables), 128, 3, 0))
    off = 12 + len(tables) * 16
    bodies = bytearray()
    for tag, body in tables:
        out += tag + struct.pack(">III", 0, off, len(body))
        pad = (4 - (len(body) % 4)) % 4
        bodies += body + b"\x00" * pad
        off += len(body) + pad
    return bytes(out + bodies)


def make_cmap_fmt4(mapping: dict[int, int]) -> bytes:
    items = sorted(mapping.items())
    # One segment per codepoint + sentinel 0xFFFF
    segs = [(cp, cp, (gid - cp) & 0xFFFF, 0) for cp, gid in items]
    segs.append((0xFFFF, 0xFFFF, 1, 0))
    sc = len(segs)
    sub = bytearray(struct.pack(">HHHHHHH", 4, 16 + sc * 8, 0, sc * 2, 0, 0, 0))
    for _, e, _, _ in segs:
        sub += struct.pack(">H", e)
    sub += struct.pack(">H", 0)
    for s, _, _, _ in segs:
        sub += struct.pack(">H", s)
    for _, _, d, _ in segs:
        sub += struct.pack(">H", d)
    for _, _, _, r in segs:
        sub += struct.pack(">H", r)
    return struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + bytes(sub)


def make_test_ttf(gsub: bytes | None = None, gpos: bytes | None = None) -> bytes:
    g0 = b""
    # gid 1: solid square (100, 100) .. (900, 900)
    g1 = make_simple_glyph([(100, 100, True), (900, 100, True), (900, 900, True), (100, 900, True)])
    # gid 2: curved dome with off-curve quadratic Bezier control point
    g2 = make_simple_glyph([(100, 100, True), (900, 100, True), (900, 500, True), (500, 950, False), (100, 500, True)])
    g3 = make_simple_glyph([(200, 200, True), (800, 200, True), (500, 800, True)])
    glyf = g0 + g1 + g2 + g3
    offs = [0, len(g0), len(g0) + len(g1), len(g0) + len(g1) + len(g2), len(glyf)]
    loca = struct.pack(">" + "I" * len(offs), *offs)
    head = bytearray(54)
    struct.pack_into(">II", head, 0, 0x00010000, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    struct.pack_into(">h", head, 50, 1)
    maxp = struct.pack(">IH", 0x00005000, 4)
    hhea = bytearray(36)
    struct.pack_into(">Ihhh", hhea, 0, 0x00010000, 800, -200, 0)
    struct.pack_into(">H", hhea, 34, 4)
    hmtx = struct.pack(">HhHhHhHh", 500, 0, 600, 0, 700, 0, 550, 0)
    cmap = make_cmap_fmt4({ord("A"): 1, ord("B"): 2, ord("C"): 3})
    tables = [
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", bytes(head)),
        (b"hhea", bytes(hhea)),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
    ]
    if gsub is not None:
        tables.append((b"GSUB", gsub))
    if gpos is not None:
        tables.append((b"GPOS", gpos))
    return make_ttf(tables)


def make_gsub_fmt1_and_fmt2(truncate_fmt2: bool = False) -> bytes:
    # Header (10B) -> LookupList at 10
    # Lookup 0: SingleSubst Format 1 (delta +2 on gid=1 -> gid=3), Coverage Format 1
    cov1 = struct.pack(">HHH", 1, 1, 1)
    sub1 = struct.pack(">HHh", 1, 6, 2) + cov1
    l0 = struct.pack(">HHHH", 1, 0, 1, 8) + sub1
    # Lookup 1: SingleSubst Format 2 (gid 2 -> gid 1), Coverage Format 2 range [2..2]
    cov2 = struct.pack(">HHHHH", 2, 1, 2, 2, 0)
    gcnt = 0 if truncate_fmt2 else 1
    sub2_body = struct.pack(">HHH", 2, 6 + gcnt * 2, gcnt)
    if not truncate_fmt2:
        sub2_body += struct.pack(">H", 1)
    sub2 = sub2_body + cov2
    l1 = struct.pack(">HHHH", 1, 0, 1, 8) + sub2
    ll_hdr_len = 2 + 4
    l0_off = ll_hdr_len
    l1_off = l0_off + len(l0)
    ll = struct.pack(">HHH", 2, l0_off, l1_off) + l0 + l1
    hdr = struct.pack(">IHHH", 0x00010000, 0, 0, 10)
    return hdr + ll


def make_gpos_pairpos(dx: int = -80, truncate_pairset: bool = False) -> bytes:
    # Header (10B) -> LookupList at 10
    # Lookup 0: PairPos Format 1, first=1, second=2, vf1=0x0004 (XAdvance), vf2=0
    cov = struct.pack(">HHH", 1, 1, 1)
    pair_set = struct.pack(">HHh", 1, 2, dx)
    if truncate_pairset:
        pair_set = pair_set[:-2]
    sub = struct.pack(">HHHHHH", 1, 12, 0x0004, 0, 1, 12 + len(cov)) + cov + pair_set
    l0 = struct.pack(">HHHH", 2, 0, 1, 8) + sub
    ll = struct.pack(">HH", 1, 4) + l0
    hdr = struct.pack(">IHHH", 0x00010000, 0, 0, 10)
    return hdr + ll


def test_opentype(cli: str, tmp: Path) -> None:
    ttf = make_test_ttf(gsub=make_gsub_fmt1_and_fmt2(), gpos=make_gpos_pairpos(-80))
    (tmp / "test.ttf").write_bytes(ttf)

    # 1. Square glyph rasterization: solid interior + empty margin
    r1 = run_cli(cli, tmp, ["font-rasterize", "test.ttf", "1", "20", "g1.rgba"])
    assert r1.returncode == 0, (r1.stdout, r1.stderr)
    w1, h1 = [int(v) for v in r1.stdout.decode().strip().split()[1].split("x")]
    b1 = (tmp / "g1.rgba").read_bytes()
    assert px(b1, w1, w1 // 2, h1 // 2)[3] == 255, "square interior must be opaque"
    assert px(b1, w1, 0, 0)[3] == 0, "margin must be transparent"

    # 2. Quadratic Bezier curve glyph rasterization: must have anti-aliased edge pixels (0 < a < 255)
    r2 = run_cli(cli, tmp, ["font-rasterize", "test.ttf", "2", "32", "g2.rgba"])
    assert r2.returncode == 0, (r2.stdout, r2.stderr)
    b2 = (tmp / "g2.rgba").read_bytes()
    alphas = b2[3::4]
    assert 255 in alphas, "curve interior must contain opaque pixels"
    assert any(0 < a < 255 for a in alphas), "quadratic curve must produce AA edge coverage"

    # Negative control: ppem=0
    expect_err(cli, tmp, ["font-rasterize", "test.ttf", "1", "0", "x.rgba"], "InvalidDimensions", "ttf-ppem0")

    # 3. GSUB LookupType 1 Format 1 (1->3) & Format 2 (2->1); lookup chaining runs sequentially (1->3, 2->1)
    rgsub = run_cli(cli, tmp, ["font-gsub", "test.ttf", "1", "2", "3"])
    assert rgsub.returncode == 0 and rgsub.stdout.strip() == b"OK 3 1 3", (rgsub.stdout, rgsub.stderr)

    # 4. GPOS LookupType 2 Format 1 direct + shape_text integration (A=1:600, B=2:700 -> AB gives 520, AA gives 600)
    rgpos = run_cli(cli, tmp, ["font-gpos", "test.ttf", "1", "2"])
    assert rgpos.returncode == 0 and rgpos.stdout.strip() == b"OK dx=-80", (rgpos.stdout, rgpos.stderr)
    rshape_ab = run_cli(cli, tmp, ["font-shape", "test.ttf", "AB"])
    assert rshape_ab.returncode == 0 and rshape_ab.stdout.strip() == b"OK count=2 1:520 2:700", (rshape_ab.stdout, rshape_ab.stderr)
    rshape_aa = run_cli(cli, tmp, ["font-shape", "test.ttf", "AA"])
    assert rshape_aa.returncode == 0 and rshape_aa.stdout.strip() == b"OK count=2 1:600 1:600", (rshape_aa.stdout, rshape_aa.stderr)

    # 5. Malformed GSUB / GPOS negative controls
    (tmp / "bad_gsub.ttf").write_bytes(make_test_ttf(gsub=make_gsub_fmt1_and_fmt2(truncate_fmt2=True)))
    expect_err(cli, tmp, ["font-gsub", "bad_gsub.ttf", "2"], "InvalidData", "gsub-oob-cov")
    (tmp / "bad_gpos.ttf").write_bytes(make_test_ttf(gpos=make_gpos_pairpos(truncate_pairset=True)))
    expect_err(cli, tmp, ["font-gpos", "bad_gpos.ttf", "1", "2"], "Truncated", "gpos-trunc-pairset")


def test_svg_gradients_and_text(cli: str, tmp: Path) -> None:
    # 1. Linear gradient (objectBoundingBox, %)
    svg_lg = """<svg width="20" height="10">
      <defs>
        <linearGradient id="lg" x1="0%" y1="0%" x2="100%" y2="0%">
          <stop offset="0%" stop-color="#ff0000"/>
          <stop offset="100%" stop-color="#0000ff"/>
        </linearGradient>
      </defs>
      <rect x="0" y="0" width="20" height="10" fill="url(#lg)"/>
    </svg>"""
    (tmp / "lg.svg").write_text(svg_lg)
    r = run_cli(cli, tmp, ["svg-render", "lg.svg", "lg.rgba"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK 20x10", (r.stdout, r.stderr)
    b = (tmp / "lg.rgba").read_bytes()
    left = px(b, 20, 0, 5)
    mid = px(b, 20, 10, 5)
    right = px(b, 20, 19, 5)
    assert left[0] > 235 and left[2] < 20 and left[3] == 255, left
    assert right[2] > 235 and right[0] < 20 and right[3] == 255, right
    assert 100 < mid[0] < 155 and 100 < mid[2] < 155 and mid[3] == 255, mid

    # 2. userSpaceOnUse with out-of-order stops (must sort stops by offset)
    svg_ug = """<svg width="20" height="10">
      <defs>
        <linearGradient id="ug" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="20" y2="0">
          <stop offset="1" stop-color="#00ff00"/>
          <stop offset="0" stop-color="#ff0000"/>
        </linearGradient>
      </defs>
      <rect x="0" y="0" width="20" height="10" fill="url(#ug)"/>
    </svg>"""
    (tmp / "ug.svg").write_text(svg_ug)
    r = run_cli(cli, tmp, ["svg-render", "ug.svg", "ug.rgba"])
    assert r.returncode == 0, r.stderr
    ub = (tmp / "ug.rgba").read_bytes()
    assert px(ub, 20, 0, 5)[0] > 235 and px(ub, 20, 19, 5)[1] > 235

    # 3. Radial gradient
    svg_rg = """<svg width="20" height="20">
      <defs>
        <radialGradient id="rg" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stop-color="#00ff00"/>
          <stop offset="100%" stop-color="#000000"/>
        </radialGradient>
      </defs>
      <rect x="0" y="0" width="20" height="20" fill="url(#rg)"/>
    </svg>"""
    (tmp / "rg.svg").write_text(svg_rg)
    r = run_cli(cli, tmp, ["svg-render", "rg.svg", "rg.rgba"])
    assert r.returncode == 0, r.stderr
    rb = (tmp / "rg.rgba").read_bytes()
    assert px(rb, 20, 10, 10)[1] > 220 and px(rb, 20, 10, 10)[3] == 255, px(rb, 20, 10, 10)
    assert px(rb, 20, 0, 0)[1] < 15 and px(rb, 20, 0, 0)[3] == 255, px(rb, 20, 0, 0)

    # 4. <text> rendering (5x7 bitmap scaled by font_size/7 = 2.0 => 1px glyph cell = 2x2 px)
    svg_txt = """<svg width="40" height="24">
      <text x="2" y="16" font-size="14" fill="#ff0000">HI</text>
    </svg>"""
    (tmp / "txt.svg").write_text(svg_txt)
    r = run_cli(cli, tmp, ["svg-render", "txt.svg", "txt.rgba"])
    assert r.returncode == 0, r.stderr
    tb = (tmp / "txt.rgba").read_bytes()
    # 'H' left vertical bar at x=2..3, y=2..15; crossbar at y=8..9
    assert px(tb, 40, 2, 2) == (255, 0, 0, 255), px(tb, 40, 2, 2)
    assert px(tb, 40, 6, 8) == (255, 0, 0, 255), px(tb, 40, 6, 8)
    # Gap between 'H' (width 10, advance 12) and 'I' (starts at x=14)
    assert px(tb, 40, 12, 8)[3] == 0, px(tb, 40, 12, 8)
    # 'I' center stem at x=18, y=8
    assert px(tb, 40, 18, 8) == (255, 0, 0, 255), px(tb, 40, 18, 8)

    # 5. <text> with gradient fill + text-anchor="middle"
    svg_tgrad = """<svg width="40" height="24">
      <defs>
        <linearGradient id="tg" x1="0%" y1="0%" x2="100%" y2="0%">
          <stop offset="0%" stop-color="#ff0000"/>
          <stop offset="100%" stop-color="#0000ff"/>
        </linearGradient>
      </defs>
      <text x="20" y="16" font-size="14" text-anchor="middle" fill="url(#tg)">HH</text>
    </svg>"""
    (tmp / "tgrad.svg").write_text(svg_tgrad)
    r = run_cli(cli, tmp, ["svg-render", "tgrad.svg", "tgrad.rgba"])
    assert r.returncode == 0, r.stderr
    tgb = (tmp / "tgrad.rgba").read_bytes()
    # Total width = 2 * 12 = 24, centered at x=20 => starts at x=8, ends at x=32
    assert px(tgb, 40, 8, 8)[0] > 200 and px(tgb, 40, 8, 8)[3] == 255
    assert px(tgb, 40, 29, 8)[2] > 200 and px(tgb, 40, 29, 8)[3] == 255

    # 6. Unknown local gradient renders transparent safely
    svg_miss = '<svg width="8" height="8"><rect x="0" y="0" width="8" height="8" fill="url(#missing)"/></svg>'
    (tmp / "miss.svg").write_text(svg_miss)
    r = run_cli(cli, tmp, ["svg-render", "miss.svg", "miss.rgba"])
    assert r.returncode == 0, r.stderr
    assert all(a == 0 for a in (tmp / "miss.rgba").read_bytes()[3::4])

    # 7. Security negative controls: external/malformed url() and inline style url()
    bad_svgs = [
        ("ext-http", '<svg width="8" height="8"><rect width="8" height="8" fill="url(http://evil/x.svg#g)"/></svg>'),
        ("ext-https", '<svg width="8" height="8"><rect width="8" height="8" fill="url(https://evil)"/></svg>'),
        ("ext-data", '<svg width="8" height="8"><rect width="8" height="8" fill="url(data:text/plain,x)"/></svg>'),
        ("bad-id", '<svg width="8" height="8"><rect width="8" height="8" fill="url(#a b)"/></svg>'),
        ("stroke-ext", '<svg width="8" height="8"><rect width="8" height="8" stroke="url(http://evil)"/></svg>'),
        ("style-url", '<svg width="8" height="8"><rect width="8" height="8" style="fill:url(#lg)"/></svg>'),
    ]
    for name, src in bad_svgs:
        p = tmp / f"bad_{name}.svg"
        p.write_text(src)
        expect_err(cli, tmp, ["svg-render", p.name, "x.rgba"], "SecurityViolation", f"svg-{name}")


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: test_d09_codecs_gpu.py <path-to-media-cli>", file=sys.stderr)
        return 2
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        test_gpu_parity(cli, tmp)
        test_webp_animation(cli, tmp)
        test_opentype(cli, tmp)
        test_svg_gradients_and_text(cli, tmp)
    print("ALL D09 CODECS & GPU TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
