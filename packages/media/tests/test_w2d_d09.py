#!/usr/bin/env python3
"""Wave 2D verification suite for D09 additions:
1. Real pure-Slime RFC 6386 VP8 lossy WebP keyframe decoding vs `dwebp -nofancy`
   (solid, stripes, checker, smooth gradient, odd dimensions, texture, q=30..95,
    normal & simple loop filters, sharpness, segments=4, partition_limit=0).
2. Animated WebP (`ANIM` + `ANMF`) compositing with real `VP8 ` & `VP8L` subframes.
3. OpenType `GPOS` LookupType 2 Format 2 (class-based `PairPos`, ClassDef fmt 1 & 2).
4. SVG `<text>`, `<linearGradient>`, and `<radialGradient>` golden pixel checks.
5. Negative controls: truncated VP8, invalid magic, inter-frame, ALPH+VP8.
"""

from __future__ import annotations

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


def make_chunk(fourcc: bytes, body: bytes) -> bytes:
    pad = b"\x00" if (len(body) & 1) else b""
    return fourcc + struct.pack("<I", len(body)) + body + pad


def make_webp(chunks: list[bytes]) -> bytes:
    payload = b"WEBP" + b"".join(chunks)
    return b"RIFF" + struct.pack("<I", len(payload)) + payload


def make_anim_webp(
    cw: int,
    ch: int,
    bg_bgra: tuple[int, int, int, int],
    frames: list[tuple[int, int, int, int, int, int, bytes]],
) -> bytes:
    vp8x = make_chunk(
        b"VP8X",
        bytes([0x02, 0, 0, 0]) + (cw - 1).to_bytes(3, "little") + (ch - 1).to_bytes(3, "little"),
    )
    anim = make_chunk(b"ANIM", bytes(bg_bgra) + struct.pack("<H", 0))
    anmfs = []
    for fx, fy, fw, fh, dur, flags, payload in frames:
        hdr = (
            (fx // 2).to_bytes(3, "little")
            + (fy // 2).to_bytes(3, "little")
            + (fw - 1).to_bytes(3, "little")
            + (fh - 1).to_bytes(3, "little")
            + dur.to_bytes(3, "little")
            + bytes([flags])
        )
        anmfs.append(make_chunk(b"ANMF", hdr + payload))
    return make_webp([vp8x, anim, *anmfs])


def extract_vp8_chunk(webp_bytes: bytes) -> bytes:
    assert webp_bytes[:4] == b"RIFF" and webp_bytes[8:12] == b"WEBP"
    pos = 12
    while pos + 8 <= len(webp_bytes):
        fcc = webp_bytes[pos : pos + 4]
        sz = struct.unpack_from("<I", webp_bytes, pos + 4)[0]
        end = pos + 8 + sz
        if fcc in (b"VP8 ", b"VP8L"):
            return webp_bytes[pos : end + (sz & 1)]
        pos = end + (sz & 1)
    raise AssertionError("missing VP8/VP8L chunk")


def test_vp8_keyframes(cli: str, tmp: Path) -> None:
    solid = Image.new("RGB", (16, 16), (38, 120, 222))

    vstripe = Image.new("RGB", (16, 16))
    hstripe = Image.new("RGB", (16, 16))
    for y in range(16):
        for x in range(16):
            vstripe.putpixel((x, y), (255, 0, 0) if x < 8 else (0, 255, 0))
            hstripe.putpixel((x, y), (255, 0, 0) if y < 8 else (0, 255, 0))

    chk16 = Image.new("RGB", (16, 16))
    for y in range(16):
        for x in range(16):
            chk16.putpixel((x, y), (240, 20, 40) if ((x // 4) + (y // 4)) % 2 == 0 else (20, 200, 240))

    grad32 = Image.new("RGB", (32, 32))
    for y in range(32):
        for x in range(32):
            grad32.putpixel((x, y), (x * 8, y * 8, (x + y) * 4))

    cb48 = Image.new("RGB", (48, 32))
    for y in range(32):
        for x in range(48):
            cb48.putpixel((x, y), (240, 30, 50) if ((x // 4) + (y // 4)) % 2 == 0 else (30, 210, 240))

    odd = Image.new("RGB", (37, 23))
    for y in range(23):
        for x in range(37):
            odd.putpixel((x, y), ((x * 19 + y * 7) % 256, (y * 23 + x * 3) % 256, (x * x + y * y) % 256))

    tex = Image.new("RGB", (64, 64))
    for y in range(64):
        for x in range(64):
            tex.putpixel((x, y), ((x * 37 ^ y * 91) & 255, (x * 13 + y * 57) & 255, ((x * y) >> 2) & 255))

    cases = [
        ("solid16_q80", solid, ["-q", "80"]),
        ("vstripe_q80_f0", vstripe, ["-q", "80", "-f", "0", "-sns", "0", "-segments", "1"]),
        ("hstripe_q80_f0", hstripe, ["-q", "80", "-f", "0", "-sns", "0", "-segments", "1"]),
        ("chk16_q95_f0", chk16, ["-q", "95", "-f", "0", "-sns", "0", "-segments", "1"]),
        ("chk16_q95_def", chk16, ["-q", "95"]),
        ("grad32_q80_def", grad32, ["-q", "80"]),
        ("grad32_q30_seg4", grad32, ["-q", "30", "-segments", "4"]),
        ("grad32_q30_norm_lf", grad32, ["-q", "30", "-f", "40", "-sharpness", "5", "-sns", "0", "-segments", "1"]),
        ("grad32_q30_simp_lf", grad32, ["-q", "30", "-f", "40", "-strong", "-sns", "0", "-segments", "1"]),
        ("cb48x32_q95_f0", cb48, ["-q", "95", "-f", "0", "-sns", "0", "-segments", "1"]),
        ("cb48x32_q50_def", cb48, ["-q", "50"]),
        ("cb48x32_q50_p0", cb48, ["-q", "50", "-partition_limit", "0", "-m", "6", "-sns", "0", "-segments", "1"]),
        ("odd37x23_q80_def", odd, ["-q", "80"]),
        ("odd37x23_q50_def", odd, ["-q", "50"]),
        ("odd37x23_q95_def", odd, ["-q", "95"]),
        ("tex64_q80_def", tex, ["-q", "80"]),
        ("tex64_q40_def", tex, ["-q", "40"]),
    ]

    worst_mae = 0.0
    worst_max = 0
    for name, img, flags in cases:
        w, h = img.size
        inp = tmp / f"{name}.png"
        wp = tmp / f"{name}.webp"
        rawp = tmp / f"{name}.raw"
        refp = tmp / f"{name}_nf.png"
        img.save(inp)
        subprocess.run(["cwebp", *flags, str(inp), "-o", str(wp)], check=True, capture_output=True)
        r = run_cli(cli, tmp, ["webp-decode", wp.name, rawp.name])
        assert r.returncode == 0 and r.stdout.decode().strip() == f"OK {w}x{h}", (name, r.stdout, r.stderr)
        got = rawp.read_bytes()
        assert len(got) == w * h * 4, (name, len(got))
        subprocess.run(["dwebp", "-nofancy", str(wp), "-o", str(refp)], check=True, capture_output=True)
        ref = Image.open(refp).convert("RGBA").tobytes()
        total = 0
        mx = 0
        for i in range(0, len(got), 4):
            assert got[i + 3] == 255, (name, "non-opaque alpha", got[i + 3])
            for c in range(3):
                d = abs(got[i + c] - ref[i + c])
                total += d
                if d > mx:
                    mx = d
        mae = total / (w * h * 3)
        worst_mae = max(worst_mae, mae)
        worst_max = max(worst_max, mx)
        assert mae <= 0.4 and mx <= 2, f"[{name}] mae={mae:.4f} max={mx}"
    print(f"PASS vp8-keyframes: {len(cases)}/{len(cases)} worst_mae={worst_mae:.4f} worst_max={worst_max}")


def test_vp8_anmf_animation(cli: str, tmp: Path) -> None:
    # Frame 0: 16x16 solid blue (VP8 ), placed at (0, 0), dispose=0
    f0_img = Image.new("RGB", (16, 16), (20, 60, 220))
    f0_img.save(tmp / "f0.png")
    subprocess.run(["cwebp", "-q", "80", str(tmp / "f0.png"), "-o", str(tmp / "f0.webp")], check=True, capture_output=True)
    c0 = extract_vp8_chunk((tmp / "f0.webp").read_bytes())

    # Frame 1: 8x8 solid green (VP8 ), placed at (4, 4), no-blend (0x02), dispose=1 (0x01)
    f1_img = Image.new("RGB", (8, 8), (30, 210, 50))
    f1_img.save(tmp / "f1.png")
    subprocess.run(["cwebp", "-q", "80", str(tmp / "f1.png"), "-o", str(tmp / "f1.webp")], check=True, capture_output=True)
    c1 = extract_vp8_chunk((tmp / "f1.webp").read_bytes())

    # Frame 2: 8x8 red (VP8L lossless), placed at (8, 8), no-blend (0x02), dispose=0
    f2_img = Image.new("RGB", (8, 8), (230, 30, 30))
    f2_img.save(tmp / "f2.png")
    subprocess.run(["cwebp", "-lossless", str(tmp / "f2.png"), "-o", str(tmp / "f2.webp")], check=True, capture_output=True)
    c2 = extract_vp8_chunk((tmp / "f2.webp").read_bytes())

    bg_bgra = (10, 10, 10, 255)  # RGBA (10, 10, 10, 255)
    anim = make_anim_webp(
        16,
        16,
        bg_bgra,
        [
            (0, 0, 16, 16, 40, 0x02, c0),
            (4, 4, 8, 8, 60, 0x03, c1),  # dispose=1 restores [4..12, 4..12] to bg before frame 2
            (8, 8, 8, 8, 80, 0x02, c2),
        ],
    )
    (tmp / "anim_mix.webp").write_bytes(anim)
    r = run_cli(cli, tmp, ["webp-anim", "anim_mix.webp", "anim_mix.raw"])
    assert r.returncode == 0, (r.stdout, r.stderr)
    assert r.stdout.decode().strip() == "OK frames=3 16x16@40 16x16@60 16x16@80", r.stdout
    buf = (tmp / "anim_mix.raw").read_bytes()
    stride = 16 * 16 * 4
    assert len(buf) == stride * 3
    fr0, fr1, fr2 = buf[:stride], buf[stride : 2 * stride], buf[2 * stride :]

    # Frame 0: blue everywhere
    p0 = px(fr0, 16, 6, 6)
    assert p0[2] > 200 and p0[0] < 50 and p0[3] == 255, p0
    # Frame 1: outer border keeps blue from frame 0, center [4..12) is green
    assert px(fr1, 16, 1, 1)[2] > 200, px(fr1, 16, 1, 1)
    p1c = px(fr1, 16, 6, 6)
    assert p1c[1] > 190 and p1c[0] < 50 and p1c[2] < 70 and p1c[3] == 255, p1c
    # Frame 2: (6, 6) was disposed back to bg (10, 10, 10), (1, 1) stays blue, (10, 10) is exact red VP8L
    assert px(fr2, 16, 6, 6) == (10, 10, 10, 255), px(fr2, 16, 6, 6)
    assert px(fr2, 16, 1, 1)[2] > 200, px(fr2, 16, 1, 1)
    assert px(fr2, 16, 10, 10) == (230, 30, 30, 255), px(fr2, 16, 10, 10)
    print("PASS vp8-anmf-animation: mixed VP8+VP8L blend/dispose verified")


def encode_alph_filtered(alpha: bytes, w: int, h: int, filt: int) -> bytes:
    out = bytearray([filt << 2])  # comp=0, pre=0
    for y in range(h):
        for x in range(w):
            idx = y * w + x
            if x == 0 and y == 0:
                pred = 0
            elif y == 0:
                pred = alpha[idx - 1]
            elif x == 0:
                pred = alpha[idx - w]
            elif filt == 1:
                pred = alpha[idx - 1]
            elif filt == 2:
                pred = alpha[idx - w]
            else:
                g = alpha[idx - 1] + alpha[idx - w] - alpha[idx - w - 1]
                pred = 0 if g < 0 else (255 if g > 255 else g)
            out.append((alpha[idx] - pred) & 0xFF)
    return bytes(out)


def test_vp8_alph_compositing(cli: str, tmp: Path) -> None:
    # 1. Real cwebp compressed (comp=1) & raw (comp=0) transparent lossy WebP (even + odd dims)
    for name, w, h, flags in [
        ("alph16_comp1", 16, 16, ["-q", "80"]),
        ("alph16_raw0", 16, 16, ["-q", "80", "-alpha_method", "0", "-alpha_filter", "none"]),
        ("alph37x23_comp1", 37, 23, ["-q", "75"]),
    ]:
        im = Image.new("RGBA", (w, h))
        for y in range(h):
            for x in range(w):
                a = (x * 17 + y * 13) & 255
                im.putpixel((x, y), ((x * 9) & 255, (y * 11) & 255, 200, a))
        inp = tmp / f"{name}.png"
        wp = tmp / f"{name}.webp"
        rawp = tmp / f"{name}.raw"
        refp = tmp / f"{name}_nf.png"
        im.save(inp)
        subprocess.run(["cwebp", *flags, str(inp), "-o", str(wp)], check=True, capture_output=True)
        r = run_cli(cli, tmp, ["webp-decode", wp.name, rawp.name])
        assert r.returncode == 0 and r.stdout.decode().strip() == f"OK {w}x{h}", (name, r.stdout, r.stderr)
        got = rawp.read_bytes()
        subprocess.run(["dwebp", "-nofancy", str(wp), "-o", str(refp)], check=True, capture_output=True)
        ref = Image.open(refp).convert("RGBA").tobytes()
        max_rgb, max_a = 0, 0
        for i in range(0, len(got), 4):
            max_rgb = max(max_rgb, *(abs(got[i + c] - ref[i + c]) for c in range(3)))
            max_a = max(max_a, abs(got[i + 3] - ref[i + 3]))
        assert max_rgb <= 2 and max_a == 0, (name, max_rgb, max_a)

    # 2. RFC 9649 ALPH comp=0 with horizontal (1), vertical (2), and gradient (3) filters vs dwebp
    w, h = 16, 16
    base = Image.new("RGB", (w, h), (180, 90, 40))
    base.save(tmp / "ab.png")
    subprocess.run(["cwebp", "-q", "80", str(tmp / "ab.png"), "-o", str(tmp / "ab.webp")], check=True, capture_output=True)
    vp8_chunk = extract_vp8_chunk((tmp / "ab.webp").read_bytes())
    alpha_vals = bytes((x * 13 + y * 29 + (x * y)) & 255 for y in range(h) for x in range(w))
    vp8x = make_chunk(b"VP8X", bytes([0x10, 0, 0, 0]) + (w - 1).to_bytes(3, "little") + (h - 1).to_bytes(3, "little"))
    for filt in (1, 2, 3):
        alph_chunk = make_chunk(b"ALPH", encode_alph_filtered(alpha_vals, w, h, filt))
        wp = tmp / f"alph_f{filt}.webp"
        wp.write_bytes(make_webp([vp8x, alph_chunk, vp8_chunk]))
        r = run_cli(cli, tmp, ["webp-decode", wp.name, f"alph_f{filt}.raw"])
        assert r.returncode == 0, (filt, r.stdout, r.stderr)
        got = (tmp / f"alph_f{filt}.raw").read_bytes()
        subprocess.run(["dwebp", "-nofancy", str(wp), "-o", str(tmp / f"alph_f{filt}_nf.png")], check=True, capture_output=True)
        ref = Image.open(tmp / f"alph_f{filt}_nf.png").convert("RGBA").tobytes()
        max_a = max(abs(got[i + 3] - ref[i + 3]) for i in range(0, len(got), 4))
        assert max_a == 0, (filt, max_a)

    # 3. Animated ANMF with ALPH+VP8 alpha-blended (blend=0 -> flags=0x00) over solid blue background
    alph_half = make_chunk(b"ALPH", b"\x00" + bytes([128] * (w * h)))
    anim = make_anim_webp(w, h, (255, 0, 0, 255), [(0, 0, w, h, 50, 0x00, alph_half + vp8_chunk)])
    (tmp / "anim_alph_vp8.webp").write_bytes(anim)
    ra = run_cli(cli, tmp, ["webp-anim", "anim_alph_vp8.webp", "anim_alph_vp8.raw"])
    assert ra.returncode == 0, (ra.stdout, ra.stderr)
    ap = px((tmp / "anim_alph_vp8.raw").read_bytes(), w, 8, 8)
    # 50% (180,90,40) over blue (0,0,255) -> R~90, G~45, B~148, A=255
    assert 75 <= ap[0] <= 105 and 30 <= ap[1] <= 60 and 130 <= ap[2] <= 165 and ap[3] == 255, ap

    # 4. Malformed ALPH negative controls
    for label, alph_body, want in [
        ("alph-empty", b"", "Truncated"),
        ("alph-reserved", b"\x40" + b"\x00" * (w * h), "InvalidHeader"),
        ("alph-pre2", b"\x20" + b"\x00" * (w * h), "InvalidHeader"),
        ("alph-comp2", b"\x02" + b"\x00" * (w * h), "UnsupportedFeature"),
        ("alph-short", b"\x00" + b"\xff" * 8, "Truncated"),
    ]:
        wp = tmp / f"{label}.webp"
        wp.write_bytes(make_webp([vp8x, make_chunk(b"ALPH", alph_body), vp8_chunk]))
        expect_err(cli, tmp, ["webp-decode", wp.name, "x.raw"], want, label)

    # Duplicate ALPH & missing ALPH when VP8X alpha=1
    (tmp / "alph_dup.webp").write_bytes(make_webp([vp8x, alph_half, alph_half, vp8_chunk]))
    expect_err(cli, tmp, ["webp-decode", "alph_dup.webp", "x.raw"], "InvalidHeader", "alph-dup")
    (tmp / "alph_missing.webp").write_bytes(make_webp([vp8x, vp8_chunk]))
    expect_err(cli, tmp, ["webp-decode", "alph_missing.webp", "x.raw"], "InvalidHeader", "alph-missing")
    print("PASS vp8-alph-compositing: comp=0/1, filt=0..3, ANMF blend, 7 neg controls verified")


def test_vp8_negative_controls(cli: str, tmp: Path) -> None:
    solid = Image.new("RGB", (16, 16), (120, 120, 120))
    solid.save(tmp / "s.png")
    subprocess.run(["cwebp", "-q", "80", str(tmp / "s.png"), "-o", str(tmp / "s.webp")], check=True, capture_output=True)
    raw = bytearray((tmp / "s.webp").read_bytes())

    # 1. Truncated VP8 chunk (< 10 bytes) rejected by probe_webp header check
    (tmp / "vp8_short.webp").write_bytes(make_webp([make_chunk(b"VP8 ", b"\x00" * 5)]))
    expect_err(cli, tmp, ["webp-decode", "vp8_short.webp", "x.raw"], "InvalidHeader", "vp8-short")

    # 2. Bad sync code (not 0x9d 0x01 0x2a) rejected by probe_webp header check
    bad_magic = bytearray(raw)
    bad_magic[23] ^= 0xFF
    (tmp / "vp8_magic.webp").write_bytes(bytes(bad_magic))
    expect_err(cli, tmp, ["webp-decode", "vp8_magic.webp", "x.raw"], "InvalidHeader", "vp8-magic")

    # 3. Inter-frame (bit 0 of frame tag == 1)
    inter = bytearray(raw)
    inter[20] |= 0x01
    (tmp / "vp8_inter.webp").write_bytes(bytes(inter))
    expect_err(cli, tmp, ["webp-decode", "vp8_inter.webp", "x.raw"], "UnsupportedFeature", "vp8-inter")

    # 4. Truncated first partition (chop last bytes)
    vp8_payload = extract_vp8_chunk(bytes(raw))[8:]
    (tmp / "vp8_trunc.webp").write_bytes(make_webp([make_chunk(b"VP8 ", vp8_payload[:14])]))
    expect_err(cli, tmp, ["webp-decode", "vp8_trunc.webp", "x.raw"], "Truncated", "vp8-trunc")
    print("PASS vp8-negative-controls: 4/4 rejected cleanly")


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


def test_gpos_format2_class_pairpos(cli: str, tmp: Path) -> None:
    # LookupType 2 Format 2 (class-based PairPos):
    # Coverage Format 1: covers first glyphs [10, 11]
    # ClassDef1 Format 1: startGlyphID=10, glyphCount=2 -> [1, 1] (glyphs 10, 11 -> class 1)
    # ClassDef2 Format 2: 1 range [20..21] -> class 1
    # ValueFormat1 = 0x0004 (XAdvance), ValueFormat2 = 0x0000
    # Class1=1, Class2=1 -> xAdvance = -55; all other entries = 0
    cov = struct.pack(">HHHH", 1, 2, 10, 11)
    cd1 = struct.pack(">HHHHH", 1, 10, 2, 1, 1)
    cd2 = struct.pack(">HHHHH", 2, 1, 20, 21, 1)
    # Class1Count=2, Class2Count=2 => 4 i16 values right after the 16-byte header per OpenType spec
    records = struct.pack(">hhhh", 0, 0, 0, -55)
    cov_off = 16 + len(records)
    cd1_off = cov_off + len(cov)
    cd2_off = cd1_off + len(cd1)
    sub = struct.pack(">HHHHHHHH", 2, cov_off, 0x0004, 0x0000, cd1_off, cd2_off, 2, 2) + records + cov + cd1 + cd2
    lookup = struct.pack(">HHHH", 2, 0, 1, 8) + sub
    ll = struct.pack(">HH", 1, 4) + lookup
    gpos = struct.pack(">IHHH", 0x00010000, 0, 0, 10) + ll
    (tmp / "gpos2.ttf").write_bytes(make_ttf([(b"GPOS", gpos)]))

    for g1, g2, want in [(10, 20, "OK dx=-55"), (11, 21, "OK dx=-55"), (10, 25, "OK dx=0"), (9, 20, "OK dx=0")]:
        r = run_cli(cli, tmp, ["font-gpos", "gpos2.ttf", str(g1), str(g2)])
        assert r.returncode == 0 and r.stdout.decode().strip() == want, (g1, g2, r.stdout, r.stderr)
    print("PASS gpos-format2: class-based PairPos (ClassDef1 fmt 1, ClassDef2 fmt 2) verified")


def test_svg_text_and_gradients(cli: str, tmp: Path) -> None:
    svg_grad = """<svg width="40" height="40">
      <defs>
        <linearGradient id="lg" x1="0" y1="0" x2="1" y2="0">
          <stop offset="0" stop-color="#ff0000"/>
          <stop offset="1" stop-color="#0000ff"/>
        </linearGradient>
        <radialGradient id="rg" cx="0.5" cy="0.5" r="0.5">
          <stop offset="0" stop-color="#00ff00"/>
          <stop offset="1" stop-color="#000000"/>
        </radialGradient>
      </defs>
      <rect x="0" y="0" width="40" height="20" fill="url(#lg)"/>
      <rect x="0" y="20" width="40" height="20" fill="url(#rg)"/>
      <text x="2" y="16" font-size="10" fill="#ffffff">HI</text>
    </svg>"""
    (tmp / "grad_text.svg").write_text(svg_grad)
    r = run_cli(cli, tmp, ["svg-render", "grad_text.svg", "grad_text.raw"])
    assert r.returncode == 0 and r.stdout.decode().strip() == "OK 40x40", (r.stdout, r.stderr)
    buf = (tmp / "grad_text.raw").read_bytes()

    # Linear gradient left edge is red-dominant, middle is blended, right edge is blue-dominant
    pl = px(buf, 40, 1, 2)
    pm = px(buf, 40, 20, 2)
    pr = px(buf, 40, 38, 2)
    assert pl[0] > 230 and pl[2] < 30 and pl[3] == 255, pl
    assert 100 <= pm[0] <= 155 and 100 <= pm[2] <= 155, pm
    assert pr[2] > 230 and pr[0] < 30 and pr[3] == 255, pr

    # Radial gradient center (20, 30) is green-dominant, corner (0, 20) is near black
    pc = px(buf, 40, 20, 30)
    po = px(buf, 40, 0, 20)
    assert pc[1] > 220 and pc[0] < 20 and pc[2] < 20, pc
    assert po[1] < 25 and po[3] == 255, po

    # <text> "HI" draws white pixels inside x=2..20, y=6..17
    white_px = sum(1 for y in range(6, 17) for x in range(2, 20) if px(buf, 40, x, y) == (255, 255, 255, 255))
    assert white_px >= 10, f"expected >=10 white glyph pixels, got {white_px}"
    print(f"PASS svg-text-gradients: linear+radial gradients + {white_px} white text pixels verified")


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: test_w2d_d09.py <path-to-media-cli>", file=sys.stderr)
        return 2
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        test_vp8_keyframes(cli, tmp)
        test_vp8_anmf_animation(cli, tmp)
        test_vp8_alph_compositing(cli, tmp)
        test_vp8_negative_controls(cli, tmp)
        test_gpos_format2_class_pairpos(cli, tmp)
        test_svg_text_and_gradients(cli, tmp)
    print("ALL WAVE 2D D09 TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
