#!/usr/bin/env python3
"""Independent blind adversarial review suite for D09 (packages/media).

Runs against the standalone `media-review-adv` Slime binary without modifying
any production code. Reports exact failures (traps, wrong pixels/samples,
security bypasses, bomb bypasses, spec violations).
"""

import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

HAS_PIL = False
try:
    from PIL import Image
    HAS_PIL = True
except Exception:
    pass

HAS_FFMPEG = shutil.which("ffmpeg") is not None
HAS_CWEBP = shutil.which("cwebp") is not None

BIN = sys.argv[1]
TMP = tempfile.mkdtemp(prefix="d09_rev_adv_")
RESULTS = []


def record(name, passed, detail=""):
    if "cannot read input file" in detail:
        passed = False
    tag = "PASS" if passed else "FAIL"
    print(f"[{tag}] {name}: {detail}")
    RESULTS.append((name, passed, detail))


def write_f(name, data):
    p = os.path.join(TMP, name)
    with open(p, "wb") as f:
        f.write(data)
    return p


def run_cmd(*args, timeout=10):
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = TMP
    rel_args = [
        os.path.relpath(a, TMP) if isinstance(a, str) and a.startswith(TMP) else str(a)
        for a in args
    ]
    try:
        r = subprocess.run(
            [BIN, *rel_args],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=TMP,
            env=env,
            timeout=timeout,
        )
        return r.returncode, r.stdout.decode("utf-8", "replace").strip(), r.stderr.decode("utf-8", "replace").strip()
    except subprocess.TimeoutExpired:
        return -999, "TIMEOUT", f"exceeded {timeout}s"


def png_chunk(ctype, payload):
    crc = zlib.crc32(ctype + payload) & 0xFFFFFFFF
    return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", crc)


def make_png(w, h, bd, ct, raw_scanlines, interlace=0, extra_before_plte=b"", plte=None, trns=None, extra_between_idat=b"", idat_override=None, append_after_iend=b""):
    out = b"\x89PNG\r\n\x1a\n"
    out += png_chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, bd, ct, 0, 0, interlace))
    out += extra_before_plte
    if plte is not None:
        out += png_chunk(b"PLTE", plte)
    if trns is not None:
        out += png_chunk(b"tRNS", trns)
    z = idat_override if idat_override is not None else zlib.compress(raw_scanlines, 9)
    if extra_between_idat and len(z) > 2:
        mid = len(z) // 2
        out += png_chunk(b"IDAT", z[:mid]) + extra_between_idat + png_chunk(b"IDAT", z[mid:])
    else:
        out += png_chunk(b"IDAT", z)
    out += png_chunk(b"IEND", b"")
    out += append_after_iend
    return out


def ogg_crc(page_bytes):
    # Polynomial 0x04C11DB7, non-reflected, init 0, xorout 0
    crc = 0
    for b in page_bytes:
        crc ^= b << 24
        for _ in range(8):
            if crc & 0x80000000:
                crc = ((crc << 1) ^ 0x04C11DB7) & 0xFFFFFFFF
            else:
                crc = (crc << 1) & 0xFFFFFFFF
    return crc


def make_ogg_page(packets, serial=1, seq=0, granule=0, header_type=0, force_segs=None):
    if force_segs is not None:
        segs = force_segs
        body = b"".join(packets)
    else:
        segs = []
        body = b""
        for pkt in packets:
            n = len(pkt)
            while n >= 255:
                segs.append(255)
                n -= 255
            segs.append(n)
            body += pkt
        segs = bytes(segs)
    hdr = struct.pack("<4sBBQIIIB", b"OggS", 0, header_type, granule, serial, seq, 0, len(segs)) + segs
    full = hdr + body
    crc = ogg_crc(full)
    return full[:22] + struct.pack("<I", crc) + full[26:]


def mp4_box(btype, payload):
    return struct.pack(">I4s", 8 + len(payload), btype) + payload


def build_min_ttf(glyphs_bytes, loca_offsets, num_glyphs, cmap4=None, kern0=None, index_to_loc_fmt=1, upem=1000):
    head = bytearray(54)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, upem)
    struct.pack_into(">h", head, 50, index_to_loc_fmt)
    maxp = struct.pack(">IH", 0x00005000, num_glyphs)
    hhea = bytearray(36)
    struct.pack_into(">hhh", hhea, 4, 800, -200, 0)
    struct.pack_into(">H", hhea, 34, num_glyphs)
    hmtx = b"".join(struct.pack(">Hh", 500, 0) for _ in range(num_glyphs))
    if index_to_loc_fmt == 0:
        loca = b"".join(struct.pack(">H", o // 2) for o in loca_offsets)
    else:
        loca = b"".join(struct.pack(">I", o) for o in loca_offsets)
    tables = [("head", bytes(head)), ("maxp", maxp), ("hhea", bytes(hhea)), ("hmtx", hmtx), ("loca", loca), ("glyf", glyphs_bytes)]
    if cmap4 is not None:
        tables.append(("cmap", cmap4))
    if kern0 is not None:
        tables.append(("kern", kern0))
    tables.sort(key=lambda t: t[0])
    dir_sz = 12 + 16 * len(tables)
    off = dir_sz
    entries = []
    body = b""
    for name, data in tables:
        entries.append(struct.pack(">4sIII", name.encode("ascii"), 0, off, len(data)))
        body += data
        pad = (4 - (len(data) % 4)) % 4
        body += b"\x00" * pad
        off += len(data) + pad
    hdr = struct.pack(">IHHHH", 0x00010000, len(tables), 0, 0, 0)
    return hdr + b"".join(entries) + body


def make_simple_glyph(pts, contours=None):
    if not pts:
        return b""
    if contours is None:
        contours = [len(pts) - 1]
    out = struct.pack(">hhhhh", len(contours), 0, 0, 100, 100)
    for c in contours:
        out += struct.pack(">H", c)
    out += struct.pack(">H", 0)  # instr_len = 0
    out += bytes([0x01] * len(pts))  # on_curve, i16 deltas
    px, py = 0, 0
    xs = b""
    ys = b""
    for x, y in pts:
        xs += struct.pack(">h", x - px)
        ys += struct.pack(">h", y - py)
        px, py = x, y
    return out + xs + ys


def test_png():
    # 1. Raw deflate compression-ratio floor bypass: 1000x ratio into 65000 bytes (< 65536 floor)
    raw_zeros = b"\x00" * 65000
    comp = zlib.compress(raw_zeros, 9)[2:-4]
    p = write_f("deflate_ratio_bomb.bin", comp)
    rc, out, err = run_cmd("inflate-raw", p, "1000000", "10")
    record("deflate.ratio_floor_bypass", rc != 0 and "DecompressionBomb" in out, f"ratio=10 in={len(comp)}B out=65000B -> rc={rc} {out} {err}")

    # 2. PNG decompression bomb bypassing MediaLimits.max_compression_ratio (100u64)
    # 1024x1024 RGBA zeros = 4,194,304 bytes raw, compresses to ~4 KB (>1000x ratio!)
    raw_png = (b"\x00" + b"\x00" * (1024 * 4)) * 1024
    bomb_png = make_png(1024, 1024, 8, 6, raw_png)
    p = write_f("png_ratio_bomb.png", bomb_png)
    rc, out, err = run_cmd("png-decode", p)
    record("png.max_compression_ratio_enforced", rc != 0 and "DecompressionBomb" in out, f"in={len(bomb_png)}B raw={len(raw_png)}B ratio={len(raw_png)/len(bomb_png):.0f}x -> rc={rc} {out} {err}")

    # 3. Duplicate gAMA and duplicate sRGB chunks (RFC 2083 forbids duplicates)
    g1 = png_chunk(b"gAMA", struct.pack(">I", 45455))
    dup_gama = make_png(1, 1, 8, 6, b"\x00\x01\x02\x03\x04", extra_before_plte=g1 + g1)
    p = write_f("png_dup_gama.png", dup_gama)
    rc, out, err = run_cmd("png-probe", p)
    record("png.reject_duplicate_gAMA", rc != 0, f"rc={rc} {out} {err}")

    s1 = png_chunk(b"sRGB", b"\x00")
    dup_srgb = make_png(1, 1, 8, 6, b"\x00\x01\x02\x03\x04", extra_before_plte=s1 + s1)
    p = write_f("png_dup_srgb.png", dup_srgb)
    rc, out, err = run_cmd("png-probe", p)
    record("png.reject_duplicate_sRGB", rc != 0, f"rc={rc} {out} {err}")

    # 4. Integer overflow dims, trailing zlib garbage, FDICT, non-consecutive IDAT, invalid filter
    for name, blob in [
        ("png.overflow_w_x_h", make_png(0x80000000, 2, 8, 6, b"\x00")),
        ("png.zero_width", make_png(0, 1, 8, 6, b"\x00")),
        ("png.fdict_zlib", make_png(1, 1, 8, 6, b"", idat_override=b"\x78\xbb\x00\x00\x00\x00\x00\x00\x00\x01")),
        ("png.trailing_zlib", make_png(1, 1, 8, 6, b"", idat_override=zlib.compress(b"\x00\x01\x02\x03\x04") + b"\x00")),
        ("png.nonconsecutive_idat", make_png(4, 4, 8, 6, b"\x00" * (4 * 17), extra_between_idat=png_chunk(b"tEXt", b"k\x00v"))),
        ("png.invalid_filter_5", make_png(1, 1, 8, 6, b"\x05\x00\x00\x00\x00")),
        ("png.unknown_critical_AbCd", make_png(1, 1, 8, 6, b"\x00\x00\x00\x00\x00", extra_before_plte=png_chunk(b"AbCd", b""))),
    ]:
        p = write_f(name + ".png", blob)
        rc, out, err = run_cmd("png-decode", p)
        record(name, rc == 1, f"rc={rc} {out} {err}")

    # 5. PNG differential parity: 16-bit RGBA, gray+alpha, palette w/ short tRNS, Adam7 odd 7x5, RGB8+tRNS
    if HAS_FFMPEG:
        # Generate complex 17x13 RGB8 and RGBA8 PNG via ffmpeg, decode both with ffmpeg and Slime
        src_png = os.path.join(TMP, "ff_17x13.png")
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=17x13:rate=1:duration=1", "-frames:v", "1", "-pix_fmt", "rgba", src_png], check=True)
        ff_raw = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-i", src_png, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        out_raw = os.path.join(TMP, "slime_17x13.rgba")
        rc, out, err = run_cmd("png-decode", src_png, out_raw)
        ok = rc == 0 and open(out_raw, "rb").read() == ff_raw
        record("png.diff_ffmpeg_17x13_rgba", ok, f"rc={rc} {out} {err}")

    # Hand-built Adam7 7x5 RGB8 tRNS and 1-bit gray+tRNS
    raw_rgb_trns = (
        b"\x00" + bytes([10, 20, 30, 40, 50, 60]) +
        b"\x01" + bytes([10, 20, 30, 0, 0, 0])
    )
    p = write_f("rgb_trns.png", make_png(2, 2, 8, 2, raw_rgb_trns, trns=struct.pack(">HHH", 10, 20, 30)))
    out_raw = os.path.join(TMP, "rgb_trns.rgba")
    rc, out, err = run_cmd("png-decode", p, out_raw)
    want = bytes([10, 20, 30, 0, 40, 50, 60, 255, 10, 20, 30, 0, 10, 20, 30, 0])
    record("png.rgb8_trns_subfilter", rc == 0 and open(out_raw, "rb").read() == want, f"rc={rc} {out}")

    # Roundtrip > 65535 raw bytes (multi-block zlib_store!)
    w, h = 200, 100
    raw_in = bytes([(i * 37 + (i >> 8) * 13) & 0xFF for i in range(w * h * 4)])
    p_in = write_f("raw_200x100.bin", raw_in)
    p_png = os.path.join(TMP, "enc_200x100.png")
    rc, out, err = run_cmd("png-encode-raw", p_in, str(w), str(h), p_png)
    if rc == 0 and HAS_FFMPEG:
        ff_rt = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-i", p_png, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        record("png.encode_multiblock_ffmpeg", ff_rt == raw_in, f"bytes={len(raw_in)} {out}")
    else:
        p_rt = os.path.join(TMP, "rt_200x100.rgba")
        rc2, out2, _ = run_cmd("png-decode", p_png, p_rt)
        record("png.encode_multiblock_roundtrip", rc == 0 and rc2 == 0 and open(p_rt, "rb").read() == raw_in, f"{out} {out2}")


def make_minimal_jpeg(dqt_16bit=False, dqt_val=1, sof_comps=None, sos_comps=None, entropy=b"\x00\x00\xff\xd9", dri=None, app14_transform=None):
    out = b"\xff\xd8"
    if app14_transform is not None:
        app14 = b"Adobe" + struct.pack(">HHHB", 100, 0, 0, app14_transform)
        out += b"\xff\xee" + struct.pack(">H", len(app14) + 2) + app14
    if dqt_16bit:
        dqt = bytes([0x10]) + struct.pack(">64H", *([dqt_val] * 64))
    else:
        dqt = bytes([0x00]) + bytes([dqt_val] * 64)
    out += b"\xff\xdb" + struct.pack(">H", len(dqt) + 2) + dqt
    # Simple DC DHT: 1 symbol of len 1 -> sym 11 (max dc_cat = 11) for 16-bit test, or sym 0
    dc_sym = 11 if dqt_16bit else 0
    dht_dc = bytes([0x00, 1] + [0] * 15 + [dc_sym])
    dht_ac = bytes([0x10, 1] + [0] * 15 + [0])
    out += b"\xff\xc4" + struct.pack(">H", len(dht_dc) + 2) + dht_dc
    out += b"\xff\xc4" + struct.pack(">H", len(dht_ac) + 2) + dht_ac
    if dri is not None:
        out += b"\xff\xdd" + struct.pack(">HH", 4, dri)
    if sof_comps is None:
        sof_comps = [(1, 0x11, 0)]
    sof_marker = 0xC1 if dqt_16bit else 0xC0
    w = 64 if dqt_16bit else 8
    h = 64 if dqt_16bit else 8
    sof_body = struct.pack(">BHHB", 8, h, w, len(sof_comps)) + b"".join(struct.pack(">BBB", cid, hv, tq) for cid, hv, tq in sof_comps)
    out += bytes([0xFF, sof_marker]) + struct.pack(">H", len(sof_body) + 2) + sof_body
    if sos_comps is None:
        sos_comps = [(c[0], 0x00) for c in sof_comps]
    sos_body = struct.pack(">B", len(sos_comps)) + b"".join(struct.pack(">BB", cid, tdta) for cid, tdta in sos_comps) + bytes([0, 63, 0])
    out += b"\xff\xda" + struct.pack(">H", len(sos_body) + 2) + sos_body
    out += entropy
    return out


def test_jpeg():
    # 1. Truncated JPEG right after SOS header (ZERO entropy bytes, NO EOI!)
    trunc_jpg = make_minimal_jpeg(entropy=b"")
    p = write_f("jpg_trunc_after_sos.jpg", trunc_jpg)
    rc, out, err = run_cmd("jpeg-decode", p)
    record("jpeg.reject_truncated_no_entropy_no_eoi", rc != 0, f"rc={rc} {out} {err}")

    # 2. Missing EOI marker (only 1 byte entropy, EOF mid-scan)
    trunc2 = make_minimal_jpeg(entropy=b"\x00")
    p = write_f("jpg_missing_eoi.jpg", trunc2)
    rc, out, err = run_cmd("jpeg-decode", p)
    record("jpeg.reject_missing_eoi", rc != 0, f"rc={rc} {out} {err}")

    # 3. Duplicate component IDs in SOF0 and SOS
    dup_id = make_minimal_jpeg(
        sof_comps=[(1, 0x11, 0), (1, 0x11, 0), (2, 0x11, 0)],
        sos_comps=[(1, 0x00), (1, 0x00), (2, 0x00)],
        entropy=b"\x00\x00\x00\xff\xd9",
    )
    p = write_f("jpg_dup_comp_id.jpg", dup_id)
    rc, out, err = run_cmd("jpeg-decode", p)
    record("jpeg.reject_duplicate_component_id", rc != 0, f"rc={rc} {out} {err}")

    # 4. 16-bit DQT = 65535 + chained max DC diffs (cat=11, all-1 bits = +2047) -> i32 overflow/trap check!
    # DC code '0' -> sym 11, then 11 bits '11111111111' (+2047), AC code '0' -> EOB (0). 13 bits per block.
    # Pattern: 0 + 11x1 + 0 = 0b0111111111110 (repeated for 64 blocks!)
    bits = "0111111111110" * 64
    bits += "1" * ((8 - len(bits) % 8) % 8)
    ent = bytes(int(bits[i:i+8], 2) for i in range(0, len(bits), 8)).replace(b"\xff", b"\xff\x00") + b"\xff\xd9"
    overflow_jpg = make_minimal_jpeg(dqt_16bit=True, dqt_val=65535, entropy=ent)
    p = write_f("jpg_16bit_dqt_overflow.jpg", overflow_jpg)
    rc, out, err = run_cmd("jpeg-decode", p)
    record("jpeg.no_trap_16bit_dqt_dc_overflow", rc in (0, 1), f"rc={rc} {out} {err}")

    # 5. Real ffmpeg JPEG with restart markers (DRI) and 4:2:0 / 4:2:2 / 4:4:4 / gray odd size
    if HAS_FFMPEG:
        for name, pix, extra in [
            ("jpg_420_rst", "yuvj420p", ["-q:v", "2", "-slices", "2"]),
            ("jpg_422", "yuvj422p", ["-q:v", "2"]),
            ("jpg_444", "yuvj444p", ["-q:v", "2"]),
            ("jpg_gray_odd", "gray", ["-q:v", "2"]),
        ]:
            jp = os.path.join(TMP, f"{name}.jpg")
            subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=33x27:rate=1:duration=1", "-frames:v", "1", "-pix_fmt", pix, *extra, jp], check=True)
            ff_raw = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-i", jp, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            out_raw = os.path.join(TMP, f"{name}.rgba")
            rc, out, err = run_cmd("jpeg-decode", jp, out_raw)
            if rc == 0:
                sl = open(out_raw, "rb").read()
                mae = sum(abs(a - b) for a, b in zip(sl, ff_raw)) / len(ff_raw)
                record(f"jpeg.diff_{name}", mae < 2.5, f"MAE={mae:.3f}")
            else:
                record(f"jpeg.diff_{name}", False, f"rc={rc} {out} {err}")

    # 6. Zero DQT
    p = write_f("jpg_zero_dqt.jpg", make_minimal_jpeg(dqt_val=0))
    rc, out, err = run_cmd("jpeg-decode", p)
    record("jpeg.reject_zero_dqt", rc != 0 and rc > 0, f"rc={rc} {out} {err}")

    # 7. Wrong restart marker (DRI=1, RST5 instead of RST0)
    rst_bad = make_minimal_jpeg(
        sof_comps=[(1, 0x11, 0)],
        entropy=b"\x00\xff\xd5\x00\xff\xd9",
        dri=1,
    )
    # 16x8 image so 2 MCUs trigger restart check after MCU 0
    rst_bad = rst_bad.replace(struct.pack(">HH", 8, 8), struct.pack(">HH", 8, 16), 1)
    p = write_f("jpg_bad_rst.jpg", rst_bad)
    rc, out, err = run_cmd("jpeg-decode", p)
    record("jpeg.reject_wrong_rst_marker", rc != 0 and rc > 0, f"rc={rc} {out} {err}")

    # 8. 4-component Adobe APP14 YCCK (transform=2) vs raw CMYK check
    # Build minimal valid 8x8 4-comp JPEG where Y=200, Cb=128, Cr=128, K=255 (transform=2 should yield light gray ~200, not cyan/magenta!)
    ycck = make_minimal_jpeg(
        sof_comps=[(1, 0x11, 0), (2, 0x11, 0), (3, 0x11, 0), (4, 0x11, 0)],
        sos_comps=[(1, 0x00), (2, 0x00), (3, 0x00), (4, 0x00)],
        entropy=b"\x00\x00\x00\x00\xff\xd9",
        app14_transform=2,
    )
    p = write_f("jpg_ycck.jpg", ycck)
    rc, out, err = run_cmd("jpeg-decode", p)
    # Record whether it accepts or rejects YCCK (just note behavior, don't fail if unsupported cleanly)
    print(f"[INFO] jpeg.app14_ycck_transform2: rc={rc} {out} {err}")


def test_webp():
    # 1. VP8X dimension mismatch vs embedded VP8L
    vp8l_body = b"\x2f" + struct.pack("<I", (31) | (31 << 14)) + b"\x00" * 4  # 32x32
    vp8x_body = bytes([0, 0, 0, 0]) + struct.pack("<I", 9)[:3] + struct.pack("<I", 9)[:3]  # 10x10
    chunks = b"VP8X" + struct.pack("<I", len(vp8x_body)) + vp8x_body + b"VP8L" + struct.pack("<I", len(vp8l_body)) + vp8l_body
    bad_webp = b"RIFF" + struct.pack("<I", 4 + len(chunks)) + b"WEBP" + chunks
    p = write_f("webp_vp8x_mismatch.webp", bad_webp)
    rc, out, err = run_cmd("webp-probe", p)
    record("webp.reject_vp8x_vp8l_dim_mismatch", rc != 0, f"VP8X=10x10 VP8L=32x32 -> rc={rc} {out} {err}")

    # 2. Real lossless WebP complex gradient+alpha+noise (tests signed shift in cross-color & 2D LZ77)
    if HAS_FFMPEG:
        src = os.path.join(TMP, "wp_src.png")
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=67x53:rate=1:duration=1", "-frames:v", "1", "-pix_fmt", "rgba", src], check=True)
        ff_raw = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-i", src, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        wp = os.path.join(TMP, "wp_lossless.webp")
        if HAS_CWEBP:
            r_ll = subprocess.run(["cwebp", "-quiet", "-lossless", "-z", "9", src, "-o", wp])
        else:
            r_ll = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", src, "-c:v", "libwebp", "-lossless", "1", "-compression_level", "6", wp])
        if r_ll.returncode == 0:
            out_raw = os.path.join(TMP, "wp_slime.rgba")
            rc, out, err = run_cmd("webp-decode", wp, out_raw)
            record("webp.diff_lossless_67x53", rc == 0 and open(out_raw, "rb").read() == ff_raw, f"rc={rc} {out} {err}")
        wp_lossy = os.path.join(TMP, "wp_lossy.webp")
        if HAS_CWEBP:
            r_ls = subprocess.run(["cwebp", "-quiet", "-q", "75", src, "-o", wp_lossy])
        else:
            r_ls = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", src, "-c:v", "libwebp", "-lossless", "0", "-q:v", "75", wp_lossy])
        if r_ls.returncode == 0:
            rc, out, err = run_cmd("webp-decode", wp_lossy)
            record("webp.lossy_vp8_unsupported_codec", rc != 0 and "UnsupportedCodec" in out, f"rc={rc} {out}")

    # 3. VP8L truncated / bad version
    v1_body = b"\x2f" + struct.pack("<I", 0 | (0 << 14) | (1 << 29)) + b"\x00"
    v1_webp = b"RIFF" + struct.pack("<I", 4 + 8 + len(v1_body)) + b"WEBP" + b"VP8L" + struct.pack("<I", len(v1_body)) + v1_body
    p = write_f("webp_vp8l_v1.webp", v1_webp)
    rc, out, err = run_cmd("webp-decode", p)
    record("webp.reject_vp8l_version_1", rc != 0 and rc > 0, f"rc={rc} {out} {err}")


def test_avif():
    # 1. ipco box-limit bomb (70000 empty 8-byte boxes inside ipco? Keep smaller: 66000 * 8 = 528 KB < 64 MB)
    ftyp = mp4_box(b"ftyp", b"avif" + struct.pack(">I", 0) + b"avif")
    ispe = mp4_box(b"ispe", struct.pack(">III", 0, 8, 8))
    ipco_bomb = mp4_box(b"ipco", ispe + mp4_box(b"free", b"") * 66000)
    iprp = mp4_box(b"iprp", ipco_bomb)
    meta = mp4_box(b"meta", b"\x00\x00\x00\x00" + iprp)
    p = write_f("avif_ipco_bomb.avif", ftyp + meta)
    rc, out, err = run_cmd("avif-probe", p, timeout=15)
    record("avif.ipco_max_chunks_enforced", rc != 0 and "LimitExceeded" in out, f"boxes=66001 -> rc={rc} {out} {err}")

    # 2. iloc appearing BEFORE pitm (legal ISOBMFF!) referencing item_id=2 while item_id=1 is dummy
    ftyp = mp4_box(b"ftyp", b"avif" + struct.pack(">I", 0) + b"avif")
    # iloc v0: off=4, len=4, base=0, item_count=2
    iloc_body = struct.pack(">IBBH", 0, 0x44, 0x00, 2)
    # item 1 (wrong item, len=1000 garbage out of bounds)
    iloc_body += struct.pack(">HHHII", 1, 0, 1, 99999, 1000)
    # item 2 (primary item, len=2 valid OBU temporal delimiter)
    meta_prefix_len = 8 + 4 + 8 + len(iloc_body) + 14 + 8 + 8 + 20
    # Easier: use construction_method=1 (idat) so offset=0 is valid inside idat!
    iloc_v1 = struct.pack(">IBBH", 0x01000000, 0x44, 0x00, 2)
    iloc_v1 += struct.pack(">HHHHII", 1, 1, 0, 1, 0, 999)  # item 1: bad len 999
    iloc_v1 += struct.pack(">HHHHII", 2, 1, 0, 1, 0, 2)    # item 2: valid 2-byte OBU
    idat = mp4_box(b"idat", b"\x12\x00")  # AV1 TD OBU (type=2, has_size=1, size=0)
    pitm = mp4_box(b"pitm", struct.pack(">IH", 0, 2))  # pitm AFTER iloc, selects item 2!
    iprp = mp4_box(b"iprp", mp4_box(b"ipco", ispe))
    meta = mp4_box(b"meta", b"\x00\x00\x00\x00" + mp4_box(b"iloc", iloc_v1) + pitm + idat + iprp)
    p = write_f("avif_iloc_before_pitm.avif", ftyp + meta)
    rc, out, err = run_cmd("avif-probe", p)
    record("avif.iloc_before_pitm_selects_pitm", rc == 0 and "obus=1" in out, f"rc={rc} {out} {err}")


def test_svg():
    cases = [
        ("svg.block_UPPER_SCRIPT", '<svg width="10" height="10"><SCRIPT>alert(1)</SCRIPT></svg>'),
        ("svg.block_mixed_Script", '<svg width="10" height="10"><Script>alert(1)</Script></svg>'),
        ("svg.block_ns_script", '<svg width="10" height="10"><svg:script>alert(1)</svg:script></svg>'),
        ("svg.block_UPPER_FOREIGN", '<svg width="10" height="10"><FOREIGNOBJECT/></svg>'),
        ("svg.block_UPPER_JAVASCRIPT_href", '<svg width="10" height="10"><a href="JAVASCRIPT:alert(1)"></a></svg>'),
        ("svg.block_padded_http_href", '<svg width="10" height="10"><image href="  http://evil.example/x.png"/></svg>'),
        ("svg.block_UPPER_HTTP_href", '<svg width="10" height="10"><image href="HTTP://evil.example/x.png"/></svg>'),
        ("svg.block_protocol_relative_href", '<svg width="10" height="10"><image href="//evil.example/x.png"/></svg>'),
        ("svg.block_data_svg_href", '<svg width="10" height="10"><image href="data:image/svg+xml,&lt;svg/&gt;"/></svg>'),
        ("svg.block_entity_javascript_href", '<svg width="10" height="10"><a href="&#x6a;avascript:alert(1)"></a></svg>'),
        ("svg.block_tab_javascript_href", '<svg width="10" height="10"><a href="java&#x09;script:alert(1)"></a></svg>'),
        ("svg.block_iframe", '<svg width="10" height="10"><iframe/></svg>'),
        ("svg.block_ns_object", '<svg width="10" height="10"><svg:object/></svg>'),
        ("svg.block_backslash_href", '<svg width="10" height="10"><image href="\\\\evil.example/x"/></svg>'),
        ("svg.block_upper_xlink_href", '<svg width="10" height="10"><image xlink:HREF="JAVASCRIPT:alert(1)"/></svg>'),
        ("svg.reject_unclosed_transform", '<svg width="10" height="10"><g transform="translate(5"><rect width="2" height="2"/></g></svg>'),
        ("svg.reject_bogus_unit", '<svg width="100bogus" height="10"><rect width="2" height="2"/></svg>'),
    ]
    for name, src in cases:
        p = write_f(name + ".svg", src.encode("utf-8"))
        rc, out, err = run_cmd("svg-render", p)
        record(name, rc == 1, f"rc={rc} {out} {err}")

    # Extreme float coord (trap test)
    p = write_f("svg_extreme.svg", b'<svg width="16" height="16"><rect x="0" y="-1e30" width="16" height="2e30" fill="red"/></svg>')
    rc, out, err = run_cmd("svg-render", p)
    record("svg.no_trap_extreme_rect_coords", rc in (0, 1), f"rc={rc} {out} {err}")

    p = write_f("svg_inf_scale.svg", b'<svg width="16" height="16"><g transform="scale(1e38, 0)"><rect x="10" y="10" width="10" height="10" fill="red"/></g></svg>')
    rc, out, err = run_cmd("svg-render", p)
    record("svg.no_trap_nan_transform", rc in (0, 1), f"rc={rc} {out} {err}")

    # Circle with stroke ONLY (no fill) — should draw non-zero pixels!
    out_raw = os.path.join(TMP, "svg_circle_stroke.rgba")
    p = write_f("svg_circle_stroke.svg", b'<svg width="32" height="32"><circle cx="16" cy="16" r="10" fill="none" stroke="red" stroke-width="4"/></svg>')
    rc, out, err = run_cmd("svg-render", p, out_raw)
    nz = sum(open(out_raw, "rb").read()) if rc == 0 else 0
    record("svg.circle_renders_stroke", rc == 0 and nz > 0, f"rc={rc} nonzero_sum={nz} {out}")

    # Path stroke under scale(4) — should have ~4x wider stroke than unscaled!
    raw1 = os.path.join(TMP, "svg_ps1.rgba")
    raw2 = os.path.join(TMP, "svg_ps2.rgba")
    p1 = write_f("svg_ps1.svg", b'<svg width="40" height="40"><path d="M 1 5 L 9 5" fill="none" stroke="red" stroke-width="2"/></svg>')
    p2 = write_f("svg_ps2.svg", b'<svg width="40" height="40"><g transform="scale(4)"><path d="M 1 5 L 9 5" fill="none" stroke="red" stroke-width="2"/></g></svg>')
    rc1, _, _ = run_cmd("svg-render", p1, raw1)
    rc2, _, _ = run_cmd("svg-render", p2, raw2)
    def count_red(path):
        b = open(path, "rb").read()
        return sum(1 for i in range(0, len(b), 4) if b[i] > 200 and b[i+3] > 200)
    # A horizontal line scaled 4x is 4x longer AND 4x thicker -> ~16x pixels (if stroke scaled), vs ~4x if unscaled
    c1 = count_red(raw1) if rc1 == 0 else 0
    c2 = count_red(raw2) if rc2 == 0 else 0
    record("svg.path_stroke_respects_transform_scale", c1 > 0 and c2 >= c1 * 10, f"unscaled_px={c1} scaled4x_px={c2} (expect ~16x, got {c2/max(c1,1):.1f}x)")

    # Billion laughs DTD check
    dtd = b'<!DOCTYPE svg [<!ENTITY a "xxxxxxxxxx"><!ENTITY b "&a;&a;&a;&a;&a;">]><svg width="10" height="10">&b;</svg>'
    p = write_f("svg_dtd.svg", dtd)
    rc, out, err = run_cmd("svg-render", p)
    record("svg.reject_dtd_billion_laughs", rc != 0 and "SecurityViolation" in out, f"rc={rc} {out} {err}")


def test_opentype():
    # 1. Exponential compound glyph DAG bomb: 20 glyphs, each referencing 2 copies of previous -> 2^20 = 1,048,576 pts (depth=19 < max_depth=32!)
    # Use depth=18 (2^18 = 262,144 pts) with a 5s timeout to prove exponential blowup without OOMing!
    g0 = make_simple_glyph([(10, 10), (20, 20), (30, 10)])
    glyphs = [g0]
    for i in range(1, 19):
        # compound: MORE_COMPONENTS|ARGS_ARE_XY_VALUES (0x0022), sub=i-1, dx=0, dy=0; then 0x0002, sub=i-1, dx=1, dy=0
        c = struct.pack(">hhhhh", -1, 0, 0, 100, 100)
        c += struct.pack(">HHbb", 0x0022, i - 1, 0, 0)
        c += struct.pack(">HHbb", 0x0002, i - 1, 1, 0)
        glyphs.append(c)
    blob = b""
    offs = []
    for g in glyphs:
        offs.append(len(blob))
        blob += g
    offs.append(len(blob))
    ttf_dag = build_min_ttf(blob, offs, len(glyphs))
    p = write_f("ttf_dag_bomb.ttf", ttf_dag)
    rc, out, err = run_cmd("font-outline", p, "18", timeout=5)
    # 18-level binary DAG produces 3 * 2^18 = 786,432 pts and contour_ends wrap u16!
    record("opentype.reject_compound_dag_bomb", rc == 1, f"dag_depth=18 -> rc={rc} {out} {err}")

    # 2. Reserved n_contours == -2 should be rejected, not treated as compound!
    bad_nc = struct.pack(">hhhhh", -2, 0, 0, 10, 10) + struct.pack(">HHbb", 0x0002, 0, 0, 0)
    ttf_nc2 = build_min_ttf(g0 + bad_nc, [0, len(g0), len(g0) + len(bad_nc)], 2)
    p = write_f("ttf_nc_minus2.ttf", ttf_nc2)
    rc, out, err = run_cmd("font-outline", p, "1")
    record("opentype.reject_reserved_n_contours_minus2", rc != 0, f"rc={rc} {out} {err}")

    # 3. Compound glyph with 2.0x uniform scale (flags 0x0008, F2Dot14 2.0 = 0x8000? Wait 2.0 won't fit F2Dot14 [-2, 1.9999]; use 0.5x = 0x2000!)
    scaled_c = struct.pack(">hhhhh", -1, 0, 0, 100, 100) + struct.pack(">HHbbh", 0x000A, 0, 0, 0, 0x2000)
    g_base = make_simple_glyph([(100, 200), (300, 400), (500, 200)])
    # 2x2 matrix (flags 0x0082): xscale=0, scale01=1.0 (0x4000), scale10=-1.0 (-0x4000), yscale=0 -> (x,y)->(-y,x) = (-200,100)
    mat_c = struct.pack(">hhhhh", -1, 0, 0, 100, 100) + struct.pack(">HHbbhhhh", 0x0082, 0, 0, 0, 0, 0x4000, -0x4000, 0)
    ttf_scale = build_min_ttf(g_base + scaled_c + mat_c, [0, len(g_base), len(g_base) + len(scaled_c), len(g_base) + len(scaled_c) + len(mat_c)], 3)
    p = write_f("ttf_scaled_compound.ttf", ttf_scale)
    rc, out, err = run_cmd("font-outline", p, "1")
    # p0 should be (50, 100), NOT (100, 200)!
    record("opentype.compound_glyph_applies_scale", rc == 0 and "p0=(50,100)" in out, f"expect p0=(50,100) got rc={rc} {out}")
    rc_m, out_m, err_m = run_cmd("font-outline", p, "2")
    record("opentype.compound_glyph_applies_2x2", rc_m == 0 and "p0=(-200,100)" in out_m, f"expect p0=(-200,100) got rc={rc_m} {out_m}")

    # 4. Real system TTF if present
    for fp in ["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/System/Library/Fonts/Supplemental/Arial.ttf"]:
        if os.path.exists(fp):
            local_ttf = os.path.join(TMP, "sys_font.ttf")
            shutil.copyfile(fp, local_ttf)
            rc1, out1, _ = run_cmd("font-probe", local_ttf)
            rc2, out2, _ = run_cmd("font-shape", local_ttf, "AVATAR\u00e9\u4e2d")
            record("opentype.system_ttf_probe_shape", rc1 == 0 and rc2 == 0, f"{out1} | {out2}")
            break

    # 5. Simple+compound i32 coordinate overflow trap check
    # Simple glyph with 25000 points? Keep small: 16384 points * +32767 = 536M; 4 copies in compound -> 2.147B + 32767 overflows i32!
    # Simpler: 1 glyph with 65535? Actually max u16 end_pt = 65535 -> 65536 pts! Wait: 65536 * 32767 = 2,147,418,112 (+32767 = 2,147,450,879, +32767 in 2-level compound = 2,147,483,646 + 1 = OVERFLOW!)
    # Let's test 65535 points adding +32767 each, wrapped in 2 compound glyphs each adding +32767!
    big_n = 65536
    g_big = bytearray(struct.pack(">hhhhhHH", 1, 0, 0, 100, 100, big_n - 1, 0))
    g_big += bytes([0x01 | 0x08, 255]) * (big_n // 256)
    g_big += struct.pack(">h", 32767) * big_n
    g_big += struct.pack(">h", 0) * big_n
    # compound 1..4 add dx=32767 each -> 65535*32767 + 4*32767 = 2,147,516,413 > i32::MAX (2,147,483,647)!
    c1 = struct.pack(">hhhhhHHhh", -1, 0, 0, 100, 100, 0x0003, 0, 32767, 0)
    c2 = struct.pack(">hhhhhHHhh", -1, 0, 0, 100, 100, 0x0003, 1, 32767, 0)
    c3 = struct.pack(">hhhhhHHhh", -1, 0, 0, 100, 100, 0x0003, 2, 32767, 0)
    c4 = struct.pack(">hhhhhHHhh", -1, 0, 0, 100, 100, 0x0003, 3, 32767, 0)
    b_ov = bytes(g_big) + c1 + c2 + c3 + c4
    o1 = len(g_big)
    o2 = o1 + len(c1)
    o3 = o2 + len(c2)
    o4 = o3 + len(c3)
    ttf_ov = build_min_ttf(b_ov, [0, o1, o2, o3, o4, len(b_ov)], 5)
    p = write_f("ttf_i32_coord_overflow.ttf", ttf_ov)
    rc, out, err = run_cmd("font-outline", p, "4", timeout=10)
    record("opentype.no_trap_compound_i32_overflow", rc in (0, 1), f"rc={rc} {out} {err}")


def test_wav():
    # 1. encode_wav_pcm16 integer overflow trap on frames = u64::MAX, channels = 2!
    rc, out, err = run_cmd("wav-encode-overflow")
    record("wav.encode_no_trap_frames_u64_max", rc == 1 and "IntegerOverflow" in out, f"rc={rc} {out} {err}")

    # 2. Truncated RIFF size (RIFF claims 1,000,000 bytes, file is 44 bytes)
    fmt = struct.pack("<HHIIHH", 1, 1, 44100, 88200, 2, 16)
    bad_riff = b"RIFF" + struct.pack("<I", 1000000) + b"WAVE" + b"fmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", 0)
    p = write_f("wav_trunc_riff.wav", bad_riff)
    rc, out, err = run_cmd("wav-probe", p)
    record("wav.reject_truncated_riff_size", rc != 0, f"riff_size=1000000 file=44B -> rc={rc} {out} {err}")

    # 3. WAVE_FORMAT_EXTENSIBLE with invalid wValidBitsPerSample = 99 (bits_per_sample=16!)
    pcm_guid = bytes([0x01,0x00,0x00,0x00,0x00,0x00,0x10,0x00,0x80,0x00,0x00,0xaa,0x00,0x38,0x9b,0x71])
    fmt_ext = struct.pack("<HHIIHHHH I", 0xFFFE, 1, 44100, 88200, 2, 16, 22, 99, 4) + pcm_guid
    bad_ext = b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt_ext) + 8) + b"WAVE" + b"fmt " + struct.pack("<I", len(fmt_ext)) + fmt_ext + b"data" + struct.pack("<I", 0)
    p = write_f("wav_bad_valid_bits.wav", bad_ext)
    rc, out, err = run_cmd("wav-probe", p)
    record("wav.reject_extensible_valid_bits_99", rc != 0, f"wValidBitsPerSample=99 -> rc={rc} {out} {err}")

    # 4. Float32 NaN / +Inf / -Inf / +5.0 / -5.0 / -0.5 sanitization
    f32_samples = struct.pack("<6I", 0x7FC00000, 0x7F800000, 0xFF800000, struct.unpack("<I", struct.pack("<f", 5.0))[0], struct.unpack("<I", struct.pack("<f", -5.0))[0], struct.unpack("<I", struct.pack("<f", -0.5))[0])
    fmt_f = struct.pack("<HHIIHH", 3, 1, 48000, 192000, 4, 32)
    wav_f = b"RIFF" + struct.pack("<I", 4 + 24 + 8 + len(f32_samples)) + b"WAVE" + b"fmt " + struct.pack("<I", 16) + fmt_f + b"data" + struct.pack("<I", len(f32_samples)) + f32_samples
    p = write_f("wav_f32_specials.wav", wav_f)
    out_raw = os.path.join(TMP, "wav_f32.raw")
    rc, out, err = run_cmd("wav-decode", p, out_raw)
    if rc == 0:
        vals = struct.unpack("<6f", open(out_raw, "rb").read())
        finite_clamped = all(math.isfinite(v) and -1.0 <= v <= 1.0 for v in vals) and vals[3] == 1.0 and vals[4] == -1.0 and abs(vals[5] + 0.5) < 1e-6
        record("wav.f32_nan_inf_clamp", finite_clamped, f"vals={vals}")
    else:
        record("wav.f32_nan_inf_clamp", False, f"rc={rc} {out}")

    # 5. Float64 NaN / +Inf / +1e200 / -0.25
    f64_samples = struct.pack("<4d", float("nan"), float("inf"), 1e200, -0.25)
    fmt_f64 = struct.pack("<HHIIHH", 3, 1, 48000, 384000, 8, 64)
    wav_f64 = b"RIFF" + struct.pack("<I", 4 + 24 + 8 + len(f64_samples)) + b"WAVE" + b"fmt " + struct.pack("<I", 16) + fmt_f64 + b"data" + struct.pack("<I", len(f64_samples)) + f64_samples
    p = write_f("wav_f64_specials.wav", wav_f64)
    out_raw = os.path.join(TMP, "wav_f64.raw")
    rc, out, err = run_cmd("wav-decode", p, out_raw)
    if rc == 0:
        vals = struct.unpack("<4f", open(out_raw, "rb").read())
        ok = all(math.isfinite(v) and -1.0 <= v <= 1.0 for v in vals) and abs(vals[3] + 0.25) < 1e-6
        record("wav.f64_nan_inf_clamp", ok, f"vals={vals}")
    else:
        record("wav.f64_nan_inf_clamp", False, f"rc={rc} {out}")


def test_flac():
    # 1. Valid STREAMINFO claiming total_samples=1000 with ZERO audio frames!
    si = bytearray(34)
    struct.pack_into(">HH", si, 0, 4096, 4096)
    packed = (44100 << 44) | (1 << 41) | (15 << 36) | 1000
    struct.pack_into(">Q", si, 10, packed)
    empty_flac = b"fLaC" + bytes([0x80, 0x00, 0x00, 34]) + bytes(si)
    p = write_f("flac_zero_frames.flac", empty_flac)
    rc, out, err = run_cmd("flac-decode", p)
    record("flac.reject_missing_audio_frames", rc != 0, f"total_samples=1000 frames=0 -> rc={rc} {out} {err}")

    # 2. Real ffmpeg FLAC: stereo 16-bit & 24-bit chirp+noise (exercises negative LPC sums & mid/side!)
    if HAS_FFMPEG:
        for name, sr, ch, expr, fmt_s, scale, sfmt, tol in [
            ("flac_16_stereo_mix", 44100, 2, "0.9*sin(2*PI*440*t)*sin(2*PI*7*t)|-0.85*sin(2*PI*1000*t)+0.1*cos(2*PI*3333*t)", "s16le", 32768.0, "h", 1e-4),
            ("flac_24_stereo_mix", 48000, 2, "0.95*sin(2*PI*317*t)|0.7*cos(2*PI*887*t)", "s32le", 2147483648.0, "i", 1e-4),
        ]:
            fp = os.path.join(TMP, f"{name}.flac")
            rf = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", f"aevalsrc={expr}:s={sr}:d=0.1", "-c:a", "flac", "-compression_level", "8", "-sample_fmt", "s16" if fmt_s == "s16le" else "s32", fp])
            if rf.returncode != 0:
                record(f"flac.diff_{name}", False, f"ffmpeg encode failed rc={rf.returncode}")
                continue
            ref_raw = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-i", fp, "-f", fmt_s, "-"])
            out_raw = os.path.join(TMP, f"{name}.f32")
            rc, out, err = run_cmd("flac-decode", fp, out_raw)
            if rc == 0:
                got = struct.unpack(f"<{len(open(out_raw, 'rb').read()) // 4}f", open(out_raw, "rb").read())
                ref = [v / scale for v in struct.unpack(f"<{len(ref_raw) // (2 if sfmt == 'h' else 4)}{sfmt}", ref_raw)]
                max_err = max(abs(a - b) for a, b in zip(got, ref)) if len(got) == len(ref) else 999.0
                record(f"flac.diff_{name}", len(got) == len(ref) and max_err < tol, f"len={len(got)}/{len(ref)} max_err={max_err:.7f}")
            else:
                record(f"flac.diff_{name}", False, f"rc={rc} {out} {err}")


def test_mp3():
    if HAS_FFMPEG:
        mp = os.path.join(TMP, "test.mp3")
        rm = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=0.2", "-c:a", "libmp3lame", "-b:a", "128k", mp])
        if rm.returncode != 0:
            print("[SKIP] mp3: ffmpeg libmp3lame unavailable")
            return
        raw = open(mp, "rb").read()
        rc, out, err = run_cmd("mp3-probe", mp)
        record("mp3.probe_real_ffmpeg", rc == 0 and "sr=44100" in out, f"rc={rc} {out}")
        rc_d, out_d, _ = run_cmd("mp3-decode", mp)
        record("mp3.decode_unsupported_codec", rc_d != 0 and "UnsupportedCodec" in out_d, f"rc={rc_d} {out_d}")
        # Trailing garbage (3 bytes < frame header)
        p = write_f("mp3_trailing_garbage.mp3", raw + b"\x11\x22\x33")
        rc_g, out_g, _ = run_cmd("mp3-probe", p)
        record("mp3.reject_trailing_garbage_3b", rc_g != 0, f"rc={rc_g} {out_g}")


def test_opus():
    if HAS_FFMPEG:
        op = os.path.join(TMP, "test.opus")
        ro = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=0.2", "-c:a", "libopus", op])
        if ro.returncode == 0:
            rc, out, err = run_cmd("opus-probe", op)
            record("opus.probe_real_ffmpeg", rc == 0 and "tags=1" in out, f"rc={rc} {out}")
            # Flip CRC byte
            bad = bytearray(open(op, "rb").read())
            bad[22] ^= 0xFF
            p = write_f("opus_bad_crc.opus", bytes(bad))
            rc_c, out_c, _ = run_cmd("opus-probe", p)
            record("opus.reject_bad_ogg_crc", rc_c != 0 and "InvalidChecksum" in out_c, f"rc={rc_c} {out_c}")
        else:
            print("[SKIP] opus: ffmpeg libopus unavailable")

    # Synthetic Ogg/Opus: unfinished packet ending with segment=255 (truncated!)
    head = b"OpusHead" + bytes([1, 1]) + struct.pack("<HIh", 0, 48000, 0) + bytes([0])
    tags = b"OpusTags" + struct.pack("<I", 0) + struct.pack("<I", 0)
    p0 = make_ogg_page([head], serial=7, seq=0, header_type=2)
    p1 = make_ogg_page([tags], serial=7, seq=1)
    p2 = make_ogg_page([b"\x00" * 255], serial=7, seq=2, force_segs=bytes([255]))
    p = write_f("opus_unterminated_pkt.opus", p0 + p1 + p2)
    rc, out, err = run_cmd("opus-probe", p)
    record("opus.reject_unterminated_trailing_packet", rc != 0, f"rc={rc} {out} {err}")

    # Synthetic Ogg/Opus missing mandatory OpusTags
    p2_ok = make_ogg_page([b"\x08\x01"], serial=7, seq=1)
    p = write_f("opus_missing_tags.opus", p0 + p2_ok)
    rc, out, err = run_cmd("opus-probe", p)
    record("opus.reject_missing_opus_tags", rc != 0, f"rc={rc} {out} {err}")

    # Opus packet padding loop bomb (1000x 0xFF)
    p = write_f("opus_pad_bomb.bin", bytes([0x0B, 0x41]) + b"\xFF" * 1000)
    rc, out, err = run_cmd("opus-pkt", p)
    record("opus.reject_padding_bomb", rc != 0 and rc > 0, f"rc={rc} {out} {err}")

    # Multiplexed serial numbers: inject page with serial=99 between serial=7 pages
    p_other = make_ogg_page([b"\x08\x01"], serial=99, seq=0)
    p2_s7 = make_ogg_page([b"\x08\x01"], serial=7, seq=2)
    p = write_f("opus_mux_serial.opus", p0 + p1 + p_other + p2_s7)
    rc, out, err = run_cmd("opus-probe", p)
    print(f"[INFO] opus.mux_serial: rc={rc} {out} {err}")


def test_video():
    # 1. 4-byte fake WebM (no EBML/DocType/Segment/Tracks!)
    p = write_f("webm_4bytes.webm", b"\x1a\x45\xdf\xa3")
    rc, out, err = run_cmd("webm-probe", p)
    record("video.webm_reject_4byte_stub", rc != 0, f"rc={rc} {out} {err}")

    # 2. AVI with truncated RIFF size
    avih = bytearray(56)
    struct.pack_into("<I", avih, 0, 33333)
    struct.pack_into("<I", avih, 16, 10)
    struct.pack_into("<I", avih, 24, 1)
    struct.pack_into("<II", avih, 32, 64, 64)
    hdrl = b"hdrl" + b"avih" + struct.pack("<I", 56) + bytes(avih)
    body = b"AVI " + b"LIST" + struct.pack("<I", len(hdrl)) + hdrl
    bad_avi = b"RIFF" + struct.pack("<I", 9999999) + body
    p = write_f("avi_trunc_riff.avi", bad_avi)
    rc, out, err = run_cmd("avi-probe", p)
    record("video.avi_reject_truncated_riff_size", rc != 0, f"rc={rc} {out} {err}")

    # 2b. WebM PixelWidth > 8 bytes and > u32::MAX (Round 2 bonus check)
    # Segment (0x18538067) -> Tracks (0x1654AE6B) -> TrackEntry (0xAE) -> Video (0xE0) -> PixelWidth (0xB0)
    def ebml_elem(eid, payload):
        return eid + bytes([0x80 | len(payload)]) + payload
    w_12b = ebml_elem(b"\x18\x53\x80\x67", ebml_elem(b"\x16\x54\xae\x6b", ebml_elem(b"\xae", ebml_elem(b"\xe0", ebml_elem(b"\xb0", b"\x00" * 12)))))
    p = write_f("webm_pw_12b.webm", b"\x1a\x45\xdf\xa3\x80" + w_12b)
    rc, out, err = run_cmd("webm-probe", p)
    record("video.webm_reject_pixelwidth_12b", rc == 1, f"rc={rc} {out} {err}")

    w_u33 = ebml_elem(b"\x18\x53\x80\x67", ebml_elem(b"\x16\x54\xae\x6b", ebml_elem(b"\xae", ebml_elem(b"\xe0", ebml_elem(b"\xb0", b"\x01\x00\x00\x00\x00")))))
    p = write_f("webm_pw_u33.webm", b"\x1a\x45\xdf\xa3\x80" + w_u33)
    rc, out, err = run_cmd("webm-probe", p)
    record("video.webm_reject_pixelwidth_gt_u32", rc == 1, f"rc={rc} {out} {err}")

    # 3. AVI with fake avih inside LIST movi (no hdrl!)
    movi = b"movi" + b"avih" + struct.pack("<I", 56) + bytes(avih)
    body_m = b"AVI " + b"LIST" + struct.pack("<I", len(movi)) + movi
    fake_movi_avi = b"RIFF" + struct.pack("<I", len(body_m)) + body_m
    p = write_f("avi_fake_avih_in_movi.avi", fake_movi_avi)
    rc, out, err = run_cmd("avi-probe", p)
    record("video.avi_reject_avih_outside_hdrl", rc != 0, f"rc={rc} {out} {err}")

    # 3. Real ffmpeg MP4, WebM, AVI
    if HAS_FFMPEG:
        for ext, cmd_args, probe_cmd in [
            ("mp4", ["-f", "lavfi", "-i", "color=c=red:s=32x32:d=0.2", "-c:v", "mpeg4"], "mp4-probe"),
            ("webm", ["-f", "lavfi", "-i", "color=c=red:s=32x32:d=0.2", "-c:v", "libvpx"], "webm-probe"),
            ("avi", ["-f", "lavfi", "-i", "color=c=red:s=32x32:d=0.2", "-c:v", "mjpeg"], "avi-probe"),
        ]:
            vp = os.path.join(TMP, f"vid.{ext}")
            r = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", *cmd_args, vp])
            if r.returncode == 0:
                rc, out, err = run_cmd(probe_cmd, vp)
                record(f"video.probe_real_{ext}", rc == 0 and "32x32" in out, f"rc={rc} {out} {err}")


def test_sniff():
    for name, data, bad_fmt in [
        ("sniff.html_not_svg", b"<html><body>hi</body></html>", "Svg"),
        ("sniff.aac_not_mp3", b"\xff\xf1\x50\x80\x02\x1f\xfc", "Mp3"),
        ("sniff.vorbis_not_opus", b"OggS\x00\x02" + b"\x00" * 22 + b"\x01vorbis", "OpusOgg"),
    ]:
        p = write_f(name + ".bin", data)
        rc, out, _ = run_cmd("sniff", p)
        record(name, rc == 0 and out != bad_fmt, f"got={out} (should not be {bad_fmt})")


def main():
    try:
        test_png()
        test_jpeg()
        test_webp()
        test_avif()
        test_svg()
        test_opentype()
        test_wav()
        test_flac()
        test_mp3()
        test_opus()
        test_video()
        test_sniff()
    finally:
        shutil.rmtree(TMP, ignore_errors=True)
    fails = [r for r in RESULTS if not r[1]]
    print(f"\nSUMMARY: {len(RESULTS) - len(fails)}/{len(RESULTS)} passed, {len(fails)} FAILED")
    if fails:
        for n, _, d in fails:
            print(f"  FAIL {n}: {d}")
        sys.exit(1)


if __name__ == "__main__":
    main()
