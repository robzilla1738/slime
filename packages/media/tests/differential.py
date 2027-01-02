#!/usr/bin/env python3
"""Differential, adversarial, security, fuzz, and benchmark suite for packages/media.

Compares Slime's native `media-cli` against independent C decoders
(Pillow/libpng/libjpeg-turbo, dwebp/cwebp, ffmpeg/ffprobe) and exercises
malformed headers, CRC/Adler-32 corruption, decompression bombs, integer
overflows, SVG DTD/XSS payloads, font compound-glyph cycles, and random fuzzing.
"""

from __future__ import annotations

import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import wave
import zlib
from pathlib import Path

try:
    from PIL import Image  # type: ignore
except ImportError:
    Image = None


def run(cmd: list[str], check: bool = True, cwd: Path | None = None) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    if cwd is not None:
        env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    res = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=cwd, env=env)
    if check and res.returncode != 0:
        raise AssertionError(
            f"command failed ({res.returncode}): {' '.join(cmd)}\n"
            f"stdout: {res.stdout.decode('utf-8', 'replace')}\n"
            f"stderr: {res.stderr.decode('utf-8', 'replace')}"
        )
    return res


def make_png_chunk(tag: bytes, payload: bytes) -> bytes:
    crc = zlib.crc32(tag + payload) & 0xFFFFFFFF
    return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", crc)


def build_raw_png(
    width: int,
    height: int,
    bit_depth: int,
    color_type: int,
    raw_scanlines: bytes,
    interlace: int = 0,
    plte: bytes | None = None,
    trns: bytes | None = None,
    idat_split: int | None = None,
) -> bytes:
    out = bytearray(b"\x89PNG\r\n\x1a\n")
    ihdr = struct.pack(">IIBBBBB", width, height, bit_depth, color_type, 0, 0, interlace)
    out += make_png_chunk(b"IHDR", ihdr)
    if plte is not None:
        out += make_png_chunk(b"PLTE", plte)
    if trns is not None:
        out += make_png_chunk(b"tRNS", trns)
    z = zlib.compress(raw_scanlines)
    if idat_split:
        for i in range(0, len(z), idat_split):
            out += make_png_chunk(b"IDAT", z[i : i + idat_split])
    else:
        out += make_png_chunk(b"IDAT", z)
    out += make_png_chunk(b"IEND", b"")
    return bytes(out)


def adam7_encode_rgba(w: int, h: int, pixels: bytes) -> bytes:
    xs = [0, 4, 0, 2, 0, 1, 0]
    ys = [0, 0, 4, 0, 2, 0, 1]
    dx = [8, 8, 4, 4, 2, 2, 1]
    dy = [8, 8, 8, 4, 4, 2, 2]
    raw = bytearray()
    for p in range(7):
        if w <= xs[p] or h <= ys[p]:
            continue
        pw = (w - xs[p] + dx[p] - 1) // dx[p]
        ph = (h - ys[p] + dy[p] - 1) // dy[p]
        for py in range(ph):
            raw.append(0)
            iy = ys[p] + py * dy[p]
            for px in range(pw):
                ix = xs[p] + px * dx[p]
                o = (iy * w + ix) * 4
                raw += pixels[o : o + 4]
    return bytes(raw)


def paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def filter_png_rgba(w: int, h: int, pixels: bytes, ftype: int) -> bytes:
    rb = w * 4
    raw = bytearray()
    prev = bytes(rb)
    for y in range(h):
        row = pixels[y * rb : (y + 1) * rb]
        raw.append(ftype)
        for i in range(rb):
            a = row[i - 4] if i >= 4 else 0
            b = prev[i]
            c = prev[i - 4] if i >= 4 else 0
            if ftype == 0:
                raw.append(row[i])
            elif ftype == 1:
                raw.append((row[i] - a) & 0xFF)
            elif ftype == 2:
                raw.append((row[i] - b) & 0xFF)
            elif ftype == 3:
                raw.append((row[i] - ((a + b) >> 1)) & 0xFF)
            elif ftype == 4:
                raw.append((row[i] - paeth(a, b, c)) & 0xFF)
        prev = row
    return bytes(raw)


def build_minimal_ttf(cyclic_compound: bool = False) -> bytes:
    """Builds a real minimal OpenType/TrueType font mapping 'A'->1, 'V'->2 with kern('A','V')=-80."""
    def pad4(b: bytes) -> bytes:
        rem = len(b) % 4
        return b + (b"\x00" * (4 - rem) if rem else b"")

    head = bytearray(54)
    struct.pack_into(">II", head, 0, 0x00010000, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    struct.pack_into(">h", head, 50, 1)  # long loca

    maxp = struct.pack(">IH", 0x00005000, 3)
    hhea = bytearray(36)
    struct.pack_into(">Ihhh", hhea, 0, 0x00010000, 800, -200, 0)
    struct.pack_into(">H", hhea, 34, 3)

    hmtx = struct.pack(">HhHhHh", 500, 0, 600, 50, 620, 40)

    # cmap fmt 4 mapping U+0041 ('A') -> 1, U+0056 ('V') -> 2
    end_codes = struct.pack(">HHH", 0x0041, 0x0056, 0xFFFF)
    start_codes = struct.pack(">HHH", 0x0041, 0x0056, 0xFFFF)
    id_deltas = struct.pack(">hhh", 1 - 0x0041, 2 - 0x0056, 1)
    id_ranges = struct.pack(">HHH", 0, 0, 0)
    sub = (
        struct.pack(">HHHHHHH", 4, 16 + 24, 0, 6, 4, 1, 2)
        + end_codes
        + struct.pack(">H", 0)
        + start_codes
        + id_deltas
        + id_ranges
    )
    cmap = struct.pack(">HHHHHI", 0, 1, 3, 1, 12, 0)
    cmap = struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + sub

    # Simple triangle glyph for gid 1, optional cyclic compound glyph for gid 1/2
    if cyclic_compound:
        # gid 1 references gid 2, gid 2 references gid 1
        g1 = struct.pack(">hhhhhHHhh", -1, 0, 0, 500, 700, 0x0003, 2, 10, 20)
        g2 = struct.pack(">hhhhhHHhh", -1, 0, 0, 500, 700, 0x0003, 1, 5, 5)
        glyf = b"" + g1 + g2
        loca = struct.pack(">IIII", 0, 0, len(g1), len(g1) + len(g2))
    else:
        # Simple 3-point triangle: (0,0), (250,700), (500,0)
        # flags: all on_curve | x_short | y_short | x_pos/y_pos appropriately
        flags = bytes([0x01 | 0x02 | 0x04 | 0x10 | 0x20, 0x01 | 0x02 | 0x04 | 0x10 | 0x20, 0x01 | 0x02 | 0x04 | 0x10])
        xs = bytes([0, 250, 250])  # deltas: 0, +250, +250
        ys = bytes([0, 250, 250])  # deltas: 0, +250, -250
        g1 = struct.pack(">hhhhhHH", 1, 0, 0, 500, 250, 2, 0) + flags + xs + ys
        g2 = g1
        glyf = g1 + g2
        loca = struct.pack(">IIII", 0, 0, len(g1), len(g1) + len(g2))

    # kern fmt 0: ('A'=1, 'V'=2) -> -80 (subtable header: 6B + fmt0 header: 8B + 1 pair: 6B = 20B)
    kern_sub = struct.pack(">HHHHHHH", 0, 14 + 6, 1, 1, 2, 0, 0) + struct.pack(">HHh", 1, 2, -80)
    kern = struct.pack(">HH", 0, 1) + kern_sub

    tables = [
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", bytes(head)),
        (b"hhea", bytes(hhea)),
        (b"hmtx", hmtx),
        (b"kern", kern),
        (b"loca", loca),
        (b"maxp", maxp),
    ]
    tables.sort(key=lambda t: t[0])
    out = bytearray(struct.pack(">IHHHH", 0x00010000, len(tables), 128, 3, 0))
    offset = 12 + len(tables) * 16
    bodies = bytearray()
    for tag, body in tables:
        out += tag + struct.pack(">III", 0, offset, len(body))
        padded = pad4(body)
        bodies += padded
        offset += len(padded)
    return bytes(out + bodies)


def check_expect_err(cli: str, args: list[str], want_prefix: str, label: str, cwd: Path | None = None) -> None:
    res = run([cli, *args], check=False, cwd=cwd)
    err = res.stderr.decode("utf-8", "replace").strip()
    if res.returncode == 0 or want_prefix not in err:
        raise AssertionError(
            f"[{label}] expected non-zero with {want_prefix!r}, got rc={res.returncode} "
            f"stdout={res.stdout.decode('utf-8','replace')!r} stderr={err!r}"
        )


def run_cli(cli: str, tmp: Path, args: list[str], check: bool = True) -> subprocess.CompletedProcess[bytes]:
    rel = [os.path.relpath(a, tmp) if isinstance(a, str) and a.startswith(str(tmp)) else str(a) for a in args]
    return run([cli, *rel], check=check, cwd=tmp)


def test_png(cli: str, tmp: Path) -> None:
    w, h = 23, 19
    rgba = bytearray()
    for y in range(h):
        for x in range(w):
            rgba += bytes([(x * 11) % 256, (y * 13) % 256, (x * y * 3) % 256, (x * 7 + y * 5) % 256])
    rgba_b = bytes(rgba)

    # All 5 filter modes + multi-IDAT + Adam7 interlacing
    for ftype in range(5):
        raw = filter_png_rgba(w, h, rgba_b, ftype)
        p = tmp / f"f{ftype}.png"
        p.write_bytes(build_raw_png(w, h, 8, 6, raw, idat_split=17))
        out = tmp / f"f{ftype}.rgba"
        run_cli(cli, tmp, ["png-decode", str(p), str(out)])
        assert out.read_bytes() == rgba_b, f"PNG filter {ftype} mismatch"

    p_adam = tmp / "adam7.png"
    p_adam.write_bytes(build_raw_png(w, h, 8, 6, adam7_encode_rgba(w, h, rgba_b), interlace=1))
    o_adam = tmp / "adam7.rgba"
    run_cli(cli, tmp, ["png-decode", str(p_adam), str(o_adam)])
    assert o_adam.read_bytes() == rgba_b, "PNG Adam7 mismatch"

    # Palette + tRNS, Gray 1/2/4/8/16, GrayAlpha 8/16, RGB8/16, RGBA8/16 via PIL & raw
    modes = [
        ("L", tmp / "g8.png"),
        ("LA", tmp / "ga8.png"),
        ("RGB", tmp / "rgb8.png"),
        ("RGBA", tmp / "rgba8.png"),
        ("P", tmp / "pal.png"),
    ]
    base_img = Image.frombytes("RGBA", (w, h), rgba_b)
    for mode, path in modes:
        im = base_img.convert(mode)
        im.save(path, format="PNG")
        ref = im.convert("RGBA").tobytes()
        out = tmp / f"{path.stem}.rgba"
        run_cli(cli, tmp, ["png-decode", str(path), str(out)])
        assert out.read_bytes() == ref, f"PNG mode {mode} mismatch vs PIL"

    # Gray 1-bit, 2-bit, 4-bit, 16-bit, RGB16, RGBA16, RGB8+tRNS
    for bd in (1, 2, 4):
        rows = bytearray()
        mask = (1 << bd) - 1
        for y in range(6):
            rows.append(0)
            cur = 0
            bits = 0
            for x in range(11):
                val = (x + y) & mask
                cur = (cur << bd) | val
                bits += bd
                if bits == 8:
                    rows.append(cur)
                    cur = 0
                    bits = 0
            if bits:
                rows.append(cur << (8 - bits))
        p = tmp / f"g{bd}.png"
        p.write_bytes(build_raw_png(11, 6, bd, 0, bytes(rows)))
        ref = Image.open(p).convert("RGBA").tobytes()
        out = tmp / f"g{bd}.rgba"
        run_cli(cli, tmp, ["png-decode", str(p), str(out)])
        assert out.read_bytes() == ref, f"PNG gray {bd}-bit mismatch vs PIL"

    # 16-bit RGBA
    raw16 = bytearray()
    for y in range(4):
        raw16.append(0)
        for x in range(5):
            raw16 += struct.pack(">HHHH", x * 12000, y * 15000, (x + y) * 5000, 65535 - x * 1000)
    p16 = tmp / "rgba16.png"
    p16.write_bytes(build_raw_png(5, 4, 16, 6, bytes(raw16)))
    o16 = tmp / "rgba16.rgba"
    run_cli(cli, tmp, ["png-decode", str(p16), str(o16)])
    got16 = o16.read_bytes()
    for y in range(4):
        for x in range(5):
            o = (y * 5 + x) * 4
            assert got16[o : o + 4] == bytes([(x * 12000) >> 8, (y * 15000) >> 8, ((x + y) * 5000) >> 8, (65535 - x * 1000) >> 8])

    # Solid 256x256 PNG (~875x ratio) must be rejected under strict_default max_compression_ratio=100
    solid = tmp / "solid256.png"
    Image.new("RGBA", (256, 256), (12, 34, 56, 255)).save(solid)
    check_expect_err(cli, ["png-decode", "solid256.png", "x"], "DecompressionBomb", "png solid256 ratio>100", cwd=tmp)

    # Roundtrip encode_png_rgba -> PIL decode
    rt_png = tmp / "rt.png"
    run_cli(cli, tmp, ["png-roundtrip", str(tmp / "rgba8.png"), str(rt_png)])
    assert Image.open(rt_png).convert("RGBA").tobytes() == rgba_b

    # Adversarial PNG: bad CRC, lying IHDR bomb, 10000x10000 OOM bomb, overflow
    good = bytearray((tmp / "f0.png").read_bytes())
    good[-1] ^= 0xFF
    bad_crc = tmp / "bad_crc.png"
    bad_crc.write_bytes(bytes(good))
    check_expect_err(cli, ["png-decode", "bad_crc.png", "x"], "InvalidChecksum", "png bad crc", cwd=tmp)

    big_png = tmp / "big.png"
    big_png.write_bytes(build_raw_png(20000, 20000, 8, 6, b"\x00"))
    check_expect_err(cli, ["png-decode", "big.png", "x"], "LimitExceeded", "png huge dims", cwd=tmp)

    bomb_png = tmp / "idat_bomb.png"
    bomb_png.write_bytes(build_raw_png(4, 4, 8, 6, b"\x00" * 200000))
    check_expect_err(cli, ["png-decode", "idat_bomb.png", "x"], "DecompressionBomb", "png idat bomb", cwd=tmp)

    raw_bomb = tmp / "raw_bomb.zlib"
    raw_bomb.write_bytes(zlib.compress(b"\x00" * 500000))
    check_expect_err(cli, ["zlib-bomb", "raw_bomb.zlib"], "DecompressionBomb", "raw zlib bomb", cwd=tmp)

    # Extra PNG edge cases: bad Adler-32, bad filter byte 5, unknown critical chunk, width=0, tRNS RGB colorkey
    bad_adler_z = bytearray(zlib.compress(b"\x00" * (1 + 4)))
    bad_adler_z[-1] ^= 0x55
    ba_png = tmp / "bad_adler.png"
    ba_png.write_bytes(
        b"\x89PNG\r\n\x1a\n"
        + make_png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0))
        + make_png_chunk(b"IDAT", bytes(bad_adler_z))
        + make_png_chunk(b"IEND", b"")
    )
    check_expect_err(cli, ["png-decode", "bad_adler.png", "x"], "InvalidChecksum", "png bad adler32", cwd=tmp)

    bf_png = tmp / "bad_filter.png"
    bf_png.write_bytes(build_raw_png(1, 1, 8, 6, b"\x05\x00\x00\x00\xff"))
    check_expect_err(cli, ["png-decode", "bad_filter.png", "x"], "InvalidData", "png bad filter", cwd=tmp)

    unk_crit = tmp / "unk_crit.png"
    unk_crit.write_bytes(
        b"\x89PNG\r\n\x1a\n"
        + make_png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0))
        + make_png_chunk(b"AbCd", b"hi")
        + make_png_chunk(b"IDAT", zlib.compress(b"\x00\x00\x00\x00\xff"))
        + make_png_chunk(b"IEND", b"")
    )
    check_expect_err(cli, ["png-decode", "unk_crit.png", "x"], "UnsupportedFeature", "png unknown critical", cwd=tmp)

    zdim_png = tmp / "zdim.png"
    zdim_png.write_bytes(build_raw_png(0, 4, 8, 6, b""))
    check_expect_err(cli, ["png-decode", "zdim.png", "x"], "InvalidDimensions", "png zero width", cwd=tmp)

    trns_rgb = tmp / "trns_rgb.png"
    trns_raw = b"\x00" + bytes([1, 2, 3, 4, 5, 6])
    trns_rgb.write_bytes(build_raw_png(2, 1, 8, 2, trns_raw, trns=struct.pack(">HHH", 1, 2, 3)))
    ot = tmp / "trns_rgb.rgba"
    run_cli(cli, tmp, ["png-decode", str(trns_rgb), str(ot)])
    assert ot.read_bytes() == bytes([1, 2, 3, 0, 4, 5, 6, 255]), ot.read_bytes()

    print("PASS png (all filters, Adam7, 1/2/4/8/16-bit, palette, tRNS, solid256, roundtrip, CRC/Adler/bombs/critical)")


def test_jpeg(cli: str, tmp: Path) -> None:
    w, h = 64, 48
    img = Image.new("RGB", (w, h))
    for y in range(h):
        for x in range(w):
            img.putpixel((x, y), ((x * 4) % 256, (y * 5) % 256, ((x + y) * 3) % 256))

    for subsampling, label in [(0, "444"), (1, "422"), (2, "420")]:
        p = tmp / f"j_{label}.jpg"
        img.save(p, format="JPEG", quality=92, subsampling=subsampling)
        out = tmp / f"j_{label}.rgba"
        run_cli(cli, tmp, ["jpeg-decode", str(p), str(out)])
        got = out.read_bytes()
        pil_ref = Image.open(p).convert("RGBA").tobytes()
        mae = sum(abs(a - b) for a, b in zip(got, pil_ref)) / len(got)
        assert mae < 2.0, f"JPEG {label} MAE vs PIL too high: {mae}"

    # Grayscale + odd size
    jg = tmp / "j_gray.jpg"
    img.convert("L").resize((37, 29)).save(jg, format="JPEG", quality=90)
    og = tmp / "j_gray.rgba"
    run_cli(cli, tmp, ["jpeg-decode", str(jg), str(og)])
    pil_g = Image.open(jg).convert("RGBA").tobytes()
    mae_g = sum(abs(a - b) for a, b in zip(og.read_bytes(), pil_g)) / len(pil_g)
    assert mae_g < 1.5, f"JPEG gray MAE vs PIL too high: {mae_g}"

    # Progressive JPEG (SOF2) decoded and verified against PIL
    for subsampling, label in [(0, "444"), (1, "422"), (2, "420")]:
        jp = tmp / f"j_prog_{label}.jpg"
        img.save(jp, format="JPEG", quality=92, subsampling=subsampling, progressive=True)
        op = tmp / f"j_prog_{label}.rgba"
        run_cli(cli, tmp, ["jpeg-decode", str(jp), str(op)])
        got_p = op.read_bytes()
        pil_p = Image.open(jp).convert("RGBA").tobytes()
        mae_p = sum(abs(a - b) for a, b in zip(got_p, pil_p)) / len(got_p)
        assert mae_p < 2.0, f"Progressive JPEG {label} MAE vs PIL too high: {mae_p}"

    # Odd 1x1 JPEG + zero-entry DQT rejection
    j1 = tmp / "j_1x1.jpg"
    Image.new("RGB", (1, 1), (200, 100, 50)).save(j1, format="JPEG", quality=95)
    o1 = tmp / "j_1x1.rgba"
    run_cli(cli, tmp, ["jpeg-decode", str(j1), str(o1)])
    assert len(o1.read_bytes()) == 4
    zdqt = tmp / "zdqt.jpg"
    zdqt.write_bytes(b"\xff\xd8\xff\xdb\x00\x43\x00" + b"\x00" * 64 + b"\xff\xd9")
    check_expect_err(cli, ["jpeg-decode", "zdqt.jpg", "x"], "InvalidData", "jpeg zero dqt", cwd=tmp)

    print("PASS jpeg (baseline + progressive 4:4:4/4:2:2/4:2:0, gray odd, 1x1 MAE < 2.0 vs PIL, zero-DQT rejected)")


def test_webp(cli: str, tmp: Path) -> None:
    if not shutil.which("cwebp"):
        print("SKIP webp (cwebp missing)")
        return
    w, h = 43, 31
    im = Image.new("RGBA", (w, h))
    for y in range(h):
        for x in range(w):
            im.putpixel((x, y), ((x * 6) % 256, (y * 8) % 256, ((x ^ y) * 5) % 256, 200 if (x + y) % 3 else 255))
    src = tmp / "wp_src.png"
    im.save(src)
    wp_ll = tmp / "wp_ll.webp"
    run(["cwebp", "-quiet", "-lossless", "-z", "6", str(src), "-o", str(wp_ll)])
    out = tmp / "wp_ll.rgba"
    run_cli(cli, tmp, ["webp-decode", str(wp_ll), str(out)])
    assert out.read_bytes() == im.tobytes(), "WebP VP8L lossless gradient+alpha mismatch vs source"

    # Palette-heavy image (exercises ColorIndexing transform)
    pal_im = Image.new("RGBA", (32, 32))
    colors = [(255, 0, 0, 255), (0, 255, 0, 255), (0, 0, 255, 255), (255, 255, 0, 128)]
    for y in range(32):
        for x in range(32):
            pal_im.putpixel((x, y), colors[(x // 4 + y // 4) % 4])
    psrc = tmp / "wp_pal_src.png"
    pal_im.save(psrc)
    wp_pal = tmp / "wp_pal.webp"
    run(["cwebp", "-quiet", "-lossless", str(psrc), "-o", str(wp_pal)])
    opal = tmp / "wp_pal.rgba"
    run_cli(cli, tmp, ["webp-decode", str(wp_pal), str(opal)])
    assert opal.read_bytes() == pal_im.tobytes(), "WebP VP8L palette mismatch"

    # Lossy VP8: decoded by pure-Slime RFC 6386 keyframe decoder (compare against dwebp -nofancy / PIL).
    wp_lossy = tmp / "wp_lossy.webp"
    run(["cwebp", "-quiet", "-q", "80", str(src), "-o", str(wp_lossy)])
    res = run_cli(cli, tmp, ["webp-probe", str(wp_lossy)])
    assert b"OK 43x31" in res.stdout
    olossy = tmp / "wp_lossy.rgba"
    res_d = run_cli(cli, tmp, ["webp-decode", str(wp_lossy), str(olossy)])
    assert res_d.returncode == 0 and b"OK 43x31" in res_d.stdout, (res_d.stdout, res_d.stderr)
    got_lossy = olossy.read_bytes()
    if shutil.which("dwebp"):
        ref_png = tmp / "wp_lossy_ref.png"
        run(["dwebp", "-quiet", "-nofancy", str(wp_lossy), "-o", str(ref_png)])
        ref_lossy = Image.open(ref_png).convert("RGBA").tobytes()
    else:
        ref_lossy = Image.open(wp_lossy).convert("RGBA").tobytes()
    assert len(got_lossy) == len(ref_lossy) == 43 * 31 * 4
    mae = sum(abs(a - b) for a, b in zip(got_lossy, ref_lossy)) / len(ref_lossy)
    assert mae < 2.0, f"WebP VP8 lossy MAE={mae:.3f}"

    print(f"PASS webp (VP8L lossless byte-exact gradient+alpha+palette vs PIL/cwebp, VP8 keyframe MAE={mae:.3f})")


def test_svg(cli: str, tmp: Path) -> None:
    svg = tmp / "test.svg"
    svg.write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">'
        '<rect x="0" y="0" width="64" height="64" fill="#ffffff"/>'
        '<rect x="8" y="8" width="20" height="20" fill="#ff0000"/>'
        '<circle cx="48" cy="16" r="10" fill="blue" fill-opacity="0.5"/>'
        '<path d="M 8 36 H 56 V 56 H 8 Z M 20 42 H 44 V 50 H 20 Z" fill="#00ff00" fill-rule="evenodd"/>'
        '<g transform="translate(2, 2)"><rect x="0" y="0" width="4" height="4" fill="black"/></g>'
        '</svg>'
    )
    out = tmp / "test_svg.rgba"
    run_cli(cli, tmp, ["svg-render", str(svg), str(out)])
    px = out.read_bytes()
    def px_at(x: int, y: int) -> tuple[int, int, int, int]:
        o = (y * 64 + x) * 4
        return (px[o], px[o + 1], px[o + 2], px[o + 3])
    assert px_at(15, 15) == (255, 0, 0, 255), px_at(15, 15)
    assert px_at(48, 16)[2] > 120 and px_at(48, 16)[0] > 120, px_at(48, 16)  # 50% blue over white
    assert px_at(12, 46) == (0, 255, 0, 255), px_at(12, 46)  # outer path ring
    assert px_at(32, 46) == (255, 255, 255, 255), px_at(32, 46)  # evenodd hole
    assert px_at(3, 3) == (0, 0, 0, 255), px_at(3, 3)  # translated black rect

    # Security checks
    lol = tmp / "lol.svg"
    lol.write_text('<!DOCTYPE svg [<!ENTITY a "xxxxxxxx">]><svg width="10" height="10">&a;</svg>')
    check_expect_err(cli, ["svg-render", "lol.svg", "x"], "SecurityViolation", "svg dtd/entity", cwd=tmp)

    xss = tmp / "xss.svg"
    xss.write_text('<svg width="10" height="10"><script>alert(1)</script></svg>')
    check_expect_err(cli, ["svg-render", "xss.svg", "x"], "SecurityViolation", "svg script", cwd=tmp)

    ext = tmp / "ext.svg"
    ext.write_text('<svg width="10" height="10"><image href="https://evil.example/x.png"/></svg>')
    check_expect_err(cli, ["svg-render", "ext.svg", "x"], "SecurityViolation", "svg ext href", cwd=tmp)

    deep = tmp / "deep.svg"
    deep.write_text('<svg width="10" height="10">' + "<g>" * 80 + "</g>" * 80 + "</svg>")
    check_expect_err(cli, ["svg-render", "deep.svg", "x"], "DepthExceeded", "svg depth bomb", cwd=tmp)

    print("PASS svg (rect/circle/path evenodd/transform/alpha + DTD/script/href/depth security)")


def test_opentype(cli: str, tmp: Path) -> None:
    ttf = tmp / "mini.ttf"
    ttf.write_bytes(build_minimal_ttf(cyclic_compound=False))
    p = run_cli(cli, tmp, ["font-probe", str(ttf)])
    assert b"OK upem=1000 glyphs=3" in p.stdout, p.stdout
    sh = run_cli(cli, tmp, ["font-shape", str(ttf), "AV"])
    # 'A' (adv 600 + kern -80 = 520), 'V' (adv 620)
    assert sh.stdout.strip() == b"OK count=2 1:520 2:620", sh.stdout
    gl = run_cli(cli, tmp, ["font-glyph", str(ttf), "1"])
    assert gl.stdout.strip() == b"OK contours=1 points=3 p0=(0,0)", gl.stdout

    # Cyclic compound glyph rejected cleanly with DepthExceeded
    cyc = tmp / "cyc.ttf"
    cyc.write_bytes(build_minimal_ttf(cyclic_compound=True))
    check_expect_err(cli, ["font-glyph", "cyc.ttf", "1"], "DepthExceeded", "font cyclic compound glyph", cwd=tmp)

    # Real system font probe + shape if present
    for cand in ["/System/Library/Fonts/Supplemental/Arial.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]:
        if os.path.exists(cand):
            dst = tmp / "sys.ttf"
            shutil.copyfile(cand, dst)
            sp = run_cli(cli, tmp, ["font-probe", str(dst)])
            assert sp.stdout.startswith(b"OK upem="), sp.stdout
            ss = run_cli(cli, tmp, ["font-shape", str(dst), "Slime"])
            assert ss.stdout.startswith(b"OK count=5 "), ss.stdout
            break

    print("PASS opentype (probe, cmap fmt 4, kern fmt 0 shaping, glyf outline, cycle bomb, system TTF)")


def test_wav_and_flac(cli: str, tmp: Path) -> None:
    sr = 16000
    nframes = 2048
    samples_i16 = [int(round(16000.0 * math.sin(2.0 * math.pi * 440.0 * i / sr))) for i in range(nframes)]
    wav16 = tmp / "s16.wav"
    with wave.open(str(wav16), "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        raw = bytearray()
        for i, s in enumerate(samples_i16):
            raw += struct.pack("<hh", s, -s // 2)
        wf.writeframes(bytes(raw))
    owav = tmp / "s16.f32"
    run_cli(cli, tmp, ["wav-decode", str(wav16), str(owav)])
    got_f = struct.unpack(f"<{nframes * 2}f", owav.read_bytes())
    max_err = max(abs(got_f[2 * i] - samples_i16[i] / 32768.0) for i in range(nframes))
    assert max_err < 1e-6, f"WAV16 max error {max_err}"

    # WAV float32 with NaN/Inf sanitized to 0.0
    f32_data = struct.pack("<ffff", 0.5, float("nan"), float("inf"), -2.5)
    fmt = struct.pack("<HHIIHH", 3, 1, 48000, 48000 * 4, 4, 32)
    w_f32 = tmp / "nan.wav"
    w_f32.write_bytes(b"RIFF" + struct.pack("<I", 4 + 24 + 8 + len(f32_data)) + b"WAVEfmt " + struct.pack("<I", 16) + fmt + b"data" + struct.pack("<I", len(f32_data)) + f32_data)
    of32 = tmp / "nan.f32"
    run_cli(cli, tmp, ["wav-decode", str(w_f32), str(of32)])
    vals = struct.unpack("<4f", of32.read_bytes())
    assert vals == (0.5, 0.0, 0.0, -1.0), vals

    # WAV roundtrip
    rt = tmp / "rt.wav"
    run_cli(cli, tmp, ["wav-roundtrip", str(wav16), str(rt)])
    assert rt.stat().st_size == wav16.stat().st_size

    # FLAC encoded by ffmpeg vs ffmpeg f32le decoded reference
    if shutil.which("ffmpeg"):
        flac = tmp / "s16.flac"
        run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(wav16), "-c:a", "flac", str(flac)])
        oflac = tmp / "s16_flac.f32"
        run_cli(cli, tmp, ["flac-decode", str(flac), str(oflac)])
        got_fl = struct.unpack(f"<{nframes * 2}f", oflac.read_bytes())
        max_fl_err = max(abs(got_fl[i] - got_f[i]) for i in range(nframes * 2))
        assert max_fl_err < 1e-6, f"FLAC max error vs WAV {max_fl_err}"

        # Flip byte in frame payload -> InvalidChecksum
        bad_fl = tmp / "bad.flac"
        fb = bytearray(flac.read_bytes())
        fb[-5] ^= 0xFF
        bad_fl.write_bytes(bytes(fb))
        check_expect_err(cli, ["flac-decode", "bad.flac", "x"], "InvalidChecksum", "flac crc16", cwd=tmp)

    print("PASS wav & flac (PCM16, float32 NaN/Inf sanitized, roundtrip, real ffmpeg FLAC exact match, CRC-16 check)")


def check_red_avif(cli: str, tmp: Path) -> None:
    """Compare a 64x48 red still to the external decoder before color conversion."""
    probe = run_cli(cli, tmp, ["avif-probe", "t.avif"])
    assert b"OK 64x48" in probe.stdout, probe.stdout
    ff = ["ffmpeg", "-y", "-loglevel", "error", "-i", str(tmp / "t.avif"), "-frames:v", "1"]
    reference = run(ff + ["-c:v", "rawvideo", "-f", "rawvideo", "-"]).stdout
    run(ff + ["-c:v", "copy", "-f", "obu", str(tmp / "red.obu")])
    run_cli(cli, tmp, ["av1-still", "red.obu", "red.planes"])
    assert reference and reference == (tmp / "red.planes").read_bytes()
    run_cli(cli, tmp, ["avif-decode", "t.avif", "red.rgba"])
    pixels = (tmp / "red.rgba").read_bytes()
    assert len(pixels) == 64 * 48 * 4
    assert min(pixels[0::4]) > 220 and max(pixels[1::4]) < 32 and max(pixels[2::4]) < 32
    assert min(pixels[3::4]) == 255


def test_mp3_opus_video(cli: str, tmp: Path) -> None:
    if not shutil.which("ffmpeg"):
        print("SKIP mp3/opus/video (ffmpeg missing)")
        return
    wav16 = tmp / "s16.wav"

    mp3 = tmp / "t.mp3"
    run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(wav16), "-c:a", "libmp3lame", "-b:a", "128k", str(mp3)])
    mp = run_cli(cli, tmp, ["mp3-probe", str(mp3)])
    assert b"OK v=1 l=3 sr=16000 ch=2" in mp.stdout or b"OK v=2 l=3 sr=16000 ch=2" in mp.stdout, mp.stdout
    check_expect_err(cli, ["mp3-probe", "bad_crc.png"], "Invalid", "mp3 bad magic", cwd=tmp)

    opus = tmp / "t.opus"
    run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(wav16), "-c:a", "libopus", str(opus)])
    op = run_cli(cli, tmp, ["opus-probe", str(opus)])
    assert b"OK ch=2 sr=16000" in op.stdout, op.stdout
    ob = bytearray(opus.read_bytes())
    ob[-3] ^= 0x01
    bad_op = tmp / "bad.opus"
    bad_op.write_bytes(bytes(ob))
    check_expect_err(cli, ["opus-probe", "bad.opus"], "InvalidChecksum", "opus ogg crc", cwd=tmp)

    # Video containers: MP4, WebM, AVI
    mp4 = tmp / "t.mp4"
    run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=size=64x48:rate=10:duration=0.3", "-c:v", "libx264", "-pix_fmt", "yuv420p", str(mp4)])
    r_mp4 = run_cli(cli, tmp, ["mp4-probe", str(mp4)])
    assert b"OK 64x48 tracks=1 samples=3" in r_mp4.stdout, r_mp4.stdout

    webm = tmp / "t.webm"
    run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=size=64x48:rate=10:duration=0.3", "-c:v", "libvpx", str(webm)])
    r_webm = run_cli(cli, tmp, ["webm-probe", str(webm)])
    assert b"OK 64x48 tracks=1" in r_webm.stdout, r_webm.stdout

    avi = tmp / "t.avi"
    run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=size=64x48:rate=10:duration=0.3", "-c:v", "mpeg4", str(avi)])
    r_avi = run_cli(cli, tmp, ["avi-probe", str(avi)])
    assert b"OK 64x48 tracks=1 frames=3" in r_avi.stdout, r_avi.stdout

    # Optional AVIF check if encoder available
    enc = subprocess.run(["ffmpeg", "-hide_banner", "-encoders"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if b"libaom-av1" in enc.stdout:
        avif = tmp / "t.avif"
        r = run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=red:s=64x48:d=0.04", "-frames:v", "1", "-c:v", "libaom-av1", "-still-picture", "1", str(avif)], check=False)
        if r.returncode == 0 and avif.exists():
            check_red_avif(cli, tmp)
            print("PASS avif (libaom-av1 planes matched FFmpeg, verified red RGBA output)")

    # Extra adversarial AVIF/MP4/WebM/AVI/Opus/MP3/SVG checks
    def box(tag: bytes, body: bytes) -> bytes:
        return struct.pack(">I", 8 + len(body)) + tag + body

    # Synthetic valid AVIF (ftyp + meta{pitm, iloc v0, iprp{ipco{ispe, av1C}}} + mdat{OBU seq hdr})
    obu_seq = bytes([0x0a, 0x03, 0x00, 0x00, 0x00])  # OBU_SEQUENCE_HEADER (type=1), has_size=1, size=3
    ftyp = box(b"ftyp", b"avif" + struct.pack(">I", 0) + b"mif1avif")
    ispe = box(b"ispe", struct.pack(">III", 0, 32, 24))
    av1c = box(b"av1C", bytes([0x81, 0x04, 0x0c, 0x00]))
    iprp = box(b"iprp", box(b"ipco", ispe + av1c))
    pitm = box(b"pitm", struct.pack(">IH", 0, 1))
    # placeholder iloc with offset patched after header sizes known
    iloc_body = struct.pack(">IBBHHHIH", 0, 0x44, 0x00, 1, 1, 0, 1, 0)
    pre_mdat_len = len(ftyp) + 8 + 4 + len(pitm) + 8 + len(iloc_body) + len(iprp) + 8
    # iloc v0: ver+flags(4), sizes(2), item_count(2), item_id(2), data_ref(2), ext_cnt(2), off(4), len(4)
    iloc_body = struct.pack(">IBBHHHHII", 0, 0x44, 0x00, 1, 1, 0, 1, pre_mdat_len, len(obu_seq))
    meta_len_check = 8 + 4 + len(pitm) + 8 + len(iloc_body) + len(iprp)
    mdat_off = len(ftyp) + meta_len_check + 8
    iloc = box(b"iloc", struct.pack(">IBBHHHHII", 0, 0x44, 0x00, 1, 1, 0, 1, mdat_off, len(obu_seq)))
    meta = box(b"meta", struct.pack(">I", 0) + pitm + iloc + iprp)
    avif_syn = tmp / "syn.avif"
    avif_syn.write_bytes(ftyp + meta + box(b"mdat", obu_seq))
    ra_syn = run_cli(cli, tmp, ["avif-probe", "syn.avif"])
    assert b"OK 32x24 obus=1 seq=1" in ra_syn.stdout, ra_syn.stdout
    # AV1 decoding is implemented; this synthetic 3-byte zeroed sequence-header-only OBU has no valid header/frame.
    check_expect_err(cli, ["avif-decode", "syn.avif"], "InvalidData", "avif syn decode", cwd=tmp)

    # MP4 64-bit overflow box + depth bomb
    bad_mp4 = tmp / "bad64.mp4"
    bad_mp4.write_bytes(box(b"ftyp", b"isom\x00\x00\x00\x00isom") + struct.pack(">I4sQ", 1, b"moov", 0xFFFFFFFFFFFFFFFF))
    check_expect_err(cli, ["mp4-probe", "bad64.mp4"], "InvalidHeader", "mp4 u64 box overflow", cwd=tmp)

    deep_mp4 = tmp / "deep.mp4"
    inner = box(b"trak", b"")
    for _ in range(40):
        inner = box(b"moov", inner)
    deep_mp4.write_bytes(box(b"ftyp", b"isom\x00\x00\x00\x00isom") + inner)
    check_expect_err(cli, ["mp4-probe", "deep.mp4"], "DepthExceeded", "mp4 depth bomb", cwd=tmp)

    # WebM VINT zero byte
    bad_webm = tmp / "bad.webm"
    bad_webm.write_bytes(b"\x1a\x45\xdf\xa3\x00\x00")
    check_expect_err(cli, ["webm-probe", "bad.webm"], "InvalidData", "webm zero vint", cwd=tmp)

    # AVI truncated chunk
    bad_avi = tmp / "bad.avi"
    bad_avi.write_bytes(b"RIFF\x20\x00\x00\x00AVI LIST\xff\xff\x00\x00hdrl")
    check_expect_err(cli, ["avi-probe", "bad.avi"], "Truncated", "avi truncated", cwd=tmp)

    # MP3 invalid ID3v2 MSB-set synchsafe size
    bad_mp3 = tmp / "bad.mp3"
    bad_mp3.write_bytes(b"ID3\x03\x00\x00\x80\x00\x00\x00" + b"\x00" * 16)
    check_expect_err(cli, ["mp3-probe", "bad.mp3"], "InvalidHeader", "mp3 bad id3v2", cwd=tmp)

    print("PASS mp3, opus, avif(synthetic), mp4, webm, avi + adversarial container/CRC/depth/overflow checks")


def test_fuzz_and_bench(cli: str, tmp: Path) -> None:
    # Also verify 1M fuzz runs natively (zero traps/panics/OOM)
    rf = run_cli(cli, tmp, ["fuzz", "1000000", "1337"])
    assert b"FUZZ_OK iters=1000000" in rf.stdout, rf.stdout
    print("PASS native fuzz:", rf.stdout.decode().strip())

    # Benchmark PNG & JPEG decode vs PIL (C libpng / libjpeg-turbo)
    # Use a textured 512x512 image so PNG compression ratio stays below strict_default's 100x cap.
    import random
    bw, bh = 512, 512
    rng = random.Random(42)
    px = bytearray()
    for y in range(bh):
        for x in range(bw):
            px += bytes([
                (x // 2 + rng.randrange(48)) & 0xFF,
                (y // 2 + rng.randrange(48)) & 0xFF,
                (((x + y) // 4) + rng.randrange(48)) & 0xFF,
                255,
            ])
    im = Image.frombytes("RGBA", (bw, bh), bytes(px))
    bp = tmp / "bench.png"
    im.save(bp)
    bj = tmp / "bench.jpg"
    im.convert("RGB").save(bj, quality=90)

    reps = 10
    t0 = time.perf_counter()
    run_cli(cli, tmp, ["png-decode-repeat", str(bp), str(reps)])
    t_slime_png = (time.perf_counter() - t0) / reps * 1000.0

    t0 = time.perf_counter()
    for _ in range(reps):
        Image.open(bp).convert("RGBA").tobytes()
    t_pil_png = (time.perf_counter() - t0) / reps * 1000.0

    t0 = time.perf_counter()
    run_cli(cli, tmp, ["jpeg-decode-repeat", str(bj), str(reps)])
    t_slime_jpg = (time.perf_counter() - t0) / reps * 1000.0

    t0 = time.perf_counter()
    for _ in range(reps):
        Image.open(bj).convert("RGBA").tobytes()
    t_pil_jpg = (time.perf_counter() - t0) / reps * 1000.0

    print(
        f"BENCH 512x512 (avg {reps} runs): "
        f"PNG slime={t_slime_png:.2f}ms pil/libpng={t_pil_png:.2f}ms ({t_slime_png / max(t_pil_png, 1e-6):.2f}x); "
        f"JPEG slime={t_slime_jpg:.2f}ms pil/turbo={t_pil_jpg:.2f}ms ({t_slime_jpg / max(t_pil_jpg, 1e-6):.2f}x)"
    )


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: differential.py <path-to-media-cli>")
        return 2
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory(prefix="d09_diff_") as td:
        tmp = Path(td)
        test_png(cli, tmp)
        test_jpeg(cli, tmp)
        test_webp(cli, tmp)
        test_svg(cli, tmp)
        test_opentype(cli, tmp)
        test_wav_and_flac(cli, tmp)
        test_mp3_opus_video(cli, tmp)
        test_fuzz_and_bench(cli, tmp)
    print("ALL D09 DIFFERENTIAL TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
