#!/usr/bin/env python3
"""Regression suite reproducing all 20 Round 1 adversarial findings for D09."""

from __future__ import annotations

import os
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path


def run_cli(cli: str, cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([cli, *args], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def expect_err(cli: str, cwd: Path, args: list[str], want: str, label: str) -> None:
    r = run_cli(cli, cwd, args)
    err = r.stderr.decode("utf-8", "replace").strip()
    if r.returncode != 1 or want not in err:
        raise AssertionError(f"[{label}] expected rc=1 with {want!r}, got rc={r.returncode} out={r.stdout!r} err={err!r}")


def box(tag: bytes, body: bytes) -> bytes:
    return struct.pack(">I", 8 + len(body)) + tag + body


def png_chunk(tag: bytes, payload: bytes) -> bytes:
    crc = zlib.crc32(tag + payload) & 0xFFFFFFFF
    return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", crc)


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


def ttf_base(num_glyphs: int, glyf: bytes, loca_offsets: list[int]) -> bytes:
    head = bytearray(54)
    struct.pack_into(">II", head, 0, 0x00010000, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    struct.pack_into(">h", head, 50, 1)
    maxp = struct.pack(">IH", 0x00005000, num_glyphs)
    hhea = bytearray(36)
    struct.pack_into(">Ihhh", hhea, 0, 0x00010000, 800, -200, 0)
    struct.pack_into(">H", hhea, 34, 1)
    hmtx = struct.pack(">Hh", 500, 0)
    loca = b"".join(struct.pack(">I", o) for o in loca_offsets)
    return make_ttf([
        (b"glyf", glyf), (b"head", bytes(head)), (b"hhea", bytes(hhea)),
        (b"hmtx", hmtx), (b"loca", loca), (b"maxp", maxp),
    ])


def simple_glyph_pts(coords: list[tuple[int, int]]) -> bytes:
    n = len(coords)
    hdr = struct.pack(">hhhhhHH", 1, 0, 0, 500, 500, n - 1, 0)
    flags = bytes([0x01] * n)
    xs = bytearray()
    ys = bytearray()
    px = py = 0
    for x, y in coords:
        xs += struct.pack(">h", x - px)
        ys += struct.pack(">h", y - py)
        px, py = x, y
    return hdr + flags + bytes(xs) + bytes(ys)


def main() -> int:
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory(prefix="d09_r2_") as td:
        tmp = Path(td)

        # 1. SVG huge coordinate overflow (no rc=101 trap)
        (tmp / "huge.svg").write_text('<svg width="16" height="16"><rect x="0" y="-1e30" width="16" height="2e30" fill="red"/></svg>')
        r = run_cli(cli, tmp, ["svg-render", "huge.svg", "huge.rgba"])
        assert r.returncode == 0, (r.returncode, r.stderr)
        px = (tmp / "huge.rgba").read_bytes()
        assert len(px) == 16 * 16 * 4 and px[:4] == bytes([255, 0, 0, 255]), px[:4]

        # 2. OpenType 18-level binary compound glyph DAG explosion (no rc=101 trap)
        g0 = simple_glyph_pts([(0, 0), (10, 0), (5, 10)])
        glyphs = [g0]
        for i in range(1, 20):
            # Each references previous glyph TWICE -> 3 * 2^19 if unbounded
            comp = (
                struct.pack(">hhhhh", -1, 0, 0, 100, 100)
                + struct.pack(">HHhh", 0x0023, i - 1, 1, 1)
                + struct.pack(">HHhh", 0x0003, i - 1, 2, 2)
            )
            glyphs.append(comp)
        buf = bytearray()
        offs = [0]
        for g in glyphs:
            buf += g
            offs.append(len(buf))
        (tmp / "dag.ttf").write_bytes(ttf_base(len(glyphs), bytes(buf), offs))
        expect_err(cli, tmp, ["font-glyph", "dag.ttf", "19"], "LimitExceeded", "otf dag bomb")

        # 3. OpenType i32 coord overflow in nested compound glyph (no rc=101 trap)
        # 65,536 points with +32767 x-deltas would exceed i32 max quickly if compounded
        # Use 65535 pts (0-indexed last_end = 65534) + compound shift
        # Here just create 1 large contour where last point x = 65534*32767 = 2,147,352,582, then dx=32767 overflows i32!
        npts = 65535
        big_g = (
            struct.pack(">hhhhhHH", 1, 0, 0, 100, 100, npts - 1, 0)
            + bytes([0x01]) * npts
            + struct.pack(">h", 32767) * npts
            + struct.pack(">h", 0) * npts
        )
        # 0x000B = ARG_1_AND_2_ARE_WORDS | ARGS_ARE_XY_VALUES | WE_HAVE_A_SCALE; scale=0x7fff (~2.0) overflows i32
        comp_ovf = struct.pack(">hhhhhHHhhh", -1, 0, 0, 100, 100, 0x000B, 0, 0, 0, 0x7fff)
        (tmp / "ovf.ttf").write_bytes(ttf_base(2, big_g + comp_ovf, [0, len(big_g), len(big_g) + len(comp_ovf)]))
        expect_err(cli, tmp, ["font-glyph", "ovf.ttf", "1"], "IntegerOverflow", "otf i32 overflow")

        # 4. WAV encode_wav_pcm16 frames=u64::MAX overflow (no rc=101 trap)
        expect_err(cli, tmp, ["wav-encode-overflow", "huge.svg"], "IntegerOverflow", "wav encode overflow")

        # 5. All 8 SVG security bypasses + data:
        bad_svgs = [
            ("s1", '<svg width="10" height="10"><SCRIPT>alert(1)</SCRIPT></svg>'),
            ("s2", '<svg width="10" height="10"><Script>alert(1)</Script></svg>'),
            ("s3", '<svg width="10" height="10"><svg:script>alert(1)</svg:script></svg>'),
            ("s4", '<svg width="10" height="10"><FOREIGNOBJECT/></svg>'),
            ("s5", '<svg width="10" height="10"><a href="JAVASCRIPT:alert(1)"/></svg>'),
            ("s6", '<svg width="10" height="10"><image href="  http://evil.example/x.png"/></svg>'),
            ("s7", '<svg width="10" height="10"><image href="HTTP://evil.example/x.png"/></svg>'),
            ("s8", '<svg width="10" height="10"><image href="//evil.example/x.png"/></svg>'),
            ("s9", '<svg width="10" height="10"><image href="data:image/svg+xml,foo"/></svg>'),
        ]
        for nm, txt in bad_svgs:
            (tmp / f"{nm}.svg").write_text(txt)
            expect_err(cli, tmp, ["svg-render", f"{nm}.svg", "x"], "SecurityViolation", f"svg {nm}")

        # 6. SVG horizontal path stroke + transform
        (tmp / "hpath.svg").write_text('<svg width="16" height="16"><path d="M 1 5 L 9 5" fill="none" stroke="red" stroke-width="2"/></svg>')
        r = run_cli(cli, tmp, ["svg-render", "hpath.svg", "hpath.rgba"])
        assert r.returncode == 0 and any((tmp / "hpath.rgba").read_bytes()), "horizontal path stroke empty"
        (tmp / "tpath.svg").write_text('<svg width="32" height="32"><g transform="translate(10,10) scale(2,2)"><path d="M 0 2 L 6 2" fill="none" stroke="red" stroke-width="2"/></g></svg>')
        r = run_cli(cli, tmp, ["svg-render", "tpath.svg", "tpath.rgba"])
        tpx = (tmp / "tpath.rgba").read_bytes()
        assert tpx[(14 * 32 + 16) * 4] == 255, "transformed path stroke missing at (16,14)"

        # 7. SVG circle & ellipse stroke
        (tmp / "cst.svg").write_text('<svg width="32" height="32"><circle cx="16" cy="16" r="10" fill="none" stroke="red" stroke-width="4"/></svg>')
        assert run_cli(cli, tmp, ["svg-render", "cst.svg", "cst.rgba"]).returncode == 0
        assert any((tmp / "cst.rgba").read_bytes()), "circle stroke empty"
        (tmp / "est.svg").write_text('<svg width="32" height="32"><ellipse cx="16" cy="16" rx="10" ry="6" fill="none" stroke="blue" stroke-width="4"/></svg>')
        assert run_cli(cli, tmp, ["svg-render", "est.svg", "est.rgba"]).returncode == 0
        assert any((tmp / "est.rgba").read_bytes()), "ellipse stroke empty"

        # 8. OpenType reserved n_contours==-2 & 0.5x scaled compound glyph
        bad_nc = struct.pack(">hhhhh", -2, 0, 0, 10, 10)
        (tmp / "nc2.ttf").write_bytes(ttf_base(1, bad_nc, [0, len(bad_nc)]))
        expect_err(cli, tmp, ["font-glyph", "nc2.ttf", "0"], "InvalidData", "otf n_contours=-2")
        gp0 = simple_glyph_pts([(100, 200), (200, 200), (150, 300)])
        # 0x000A = ARGS_ARE_XY_VALUES (0x02) | WE_HAVE_A_SCALE (0x08); arg1/arg2 are signed bytes (i8)
        g_sc = struct.pack(">hhhhhHHbbh", -1, 0, 0, 200, 200, 0x000A, 0, 0, 0, 0x2000)
        (tmp / "sc.ttf").write_bytes(ttf_base(2, gp0 + g_sc, [0, len(gp0), len(gp0) + len(g_sc)]))
        r = run_cli(cli, tmp, ["font-glyph", "sc.ttf", "1"])
        assert r.returncode == 0 and b"p0=(50,100)" in r.stdout, r.stdout

        # 9. JPEG 0 entropy bytes / missing EOI / duplicate component IDs / APP14 transform=2
        dqt = b"\xff\xdb\x00\x43\x00" + b"\x10" * 64
        dht_dc = b"\xff\xc4\x00\x14\x00" + bytes([1] + [0] * 15) + b"\x00"
        dht_ac = b"\xff\xc4\x00\x14\x10" + bytes([1] + [0] * 15) + b"\x00"
        sof_1 = b"\xff\xc0\x00\x0b\x08\x00\x08\x00\x08\x01\x01\x11\x00"
        sos_1 = b"\xff\xda\x00\x08\x01\x01\x00\x00\x3f\x00"
        (tmp / "noent.jpg").write_bytes(b"\xff\xd8" + dqt + dht_dc + dht_ac + sof_1 + sos_1)
        expect_err(cli, tmp, ["jpeg-decode", "noent.jpg", "x"], "Truncated", "jpeg 0 entropy")
        (tmp / "noeoi.jpg").write_bytes(b"\xff\xd8" + dqt + dht_dc + dht_ac + sof_1 + sos_1 + b"\x00\x00")
        expect_err(cli, tmp, ["jpeg-decode", "noeoi.jpg", "x"], "Truncated", "jpeg missing EOI")
        sof_dup = b"\xff\xc0\x00\x11\x08\x00\x08\x00\x08\x03\x01\x11\x00\x01\x11\x00\x03\x11\x00"
        (tmp / "dup.jpg").write_bytes(b"\xff\xd8" + dqt + dht_dc + dht_ac + sof_dup + sos_1 + b"\x00\xff\xd9")
        expect_err(cli, tmp, ["jpeg-decode", "dup.jpg", "x"], "InvalidHeader", "jpeg dup comp id")
        app14_ycck = b"\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00\x00\x02"
        (tmp / "ycck.jpg").write_bytes(b"\xff\xd8" + app14_ycck + dqt + sof_1 + b"\xff\xd9")
        # Adobe 4-component YCCK decoding landed in ycck.md (verified exact vs Pillow in test_jpeg_ycck.py);
        # this fixture sends a 1-component SOF0 followed immediately by EOI with no SOS scan, so jpeg.slime:1445 rejects it as InvalidData.
        expect_err(cli, tmp, ["jpeg-decode", "ycck.jpg", "x"], "InvalidData", "jpeg app14 ycck")

        # 10. AVIF ipco > 65536 boxes + iloc before pitm
        ftyp = box(b"ftyp", b"avif\x00\x00\x00\x00avif")
        many = b"".join(box(b"free", b"") for _ in range(66001))
        meta_many = box(b"meta", b"\x00\x00\x00\x00" + box(b"iprp", box(b"ipco", many)))
        (tmp / "many.avif").write_bytes(ftyp + meta_many)
        expect_err(cli, tmp, ["avif-probe", "many.avif"], "LimitExceeded", "avif ipco 66001")

        obu = bytes([0x0a, 0x03, 0x00, 0x00, 0x00])
        ispe = box(b"ispe", struct.pack(">III", 0, 16, 16))
        av1c = box(b"av1C", bytes([0x81, 0x04, 0x0c, 0x00]))
        iprp = box(b"iprp", box(b"ipco", ispe + av1c))
        pitm = box(b"pitm", struct.pack(">IH", 0, 2))
        iloc_ph = box(b"iloc", struct.pack(">IBBHHHHII", 0, 0x44, 0x00, 1, 2, 0, 1, 0, len(obu)))
        mdat_off = len(ftyp) + 8 + 4 + len(iloc_ph) + len(pitm) + len(iprp) + 8
        iloc = box(b"iloc", struct.pack(">IBBHHHHII", 0, 0x44, 0x00, 1, 2, 0, 1, mdat_off, len(obu)))
        meta_ord = box(b"meta", b"\x00\x00\x00\x00" + iloc + pitm + iprp)
        (tmp / "ord.avif").write_bytes(ftyp + meta_ord + box(b"mdat", obu))
        r = run_cli(cli, tmp, ["avif-probe", "ord.avif"])
        assert r.returncode == 0 and b"OK 16x16 obus=1 seq=1" in r.stdout, (r.stdout, r.stderr)

        # 11. inflate_raw_limited ratio=10 (no 64KB floor!) & PNG ratio=100 enforced
        z79 = zlib.compress(b"\x00" * 65000)
        (tmp / "z79.z").write_bytes(z79)
        expect_err(cli, tmp, ["zlib-ratio", "z79.z", "65536", "10"], "DecompressionBomb", "zlib ratio=10")
        png_1012 = (
            b"\x89PNG\r\n\x1a\n"
            + png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1024, 1024, 8, 6, 0, 0, 0))
            + png_chunk(b"IDAT", zlib.compress(b"\x00" * (1024 * (1 + 1024 * 4))))
            + png_chunk(b"IEND", b"")
        )
        (tmp / "p1012.png").write_bytes(png_1012)
        expect_err(cli, tmp, ["png-decode", "p1012.png", "x"], "DecompressionBomb", "png 1012x ratio")
        r = run_cli(cli, tmp, ["png-decode-ratio", "p1012.png", "p1012.rgba", "0"])
        assert r.returncode == 0 and b"OK 1024x1024" in r.stdout, (r.stdout, r.stderr)

        # 12. WebP VP8X=10x10 wrapping VP8L=32x32 mismatch
        vp8x_body = bytes([0, 0, 0, 0]) + struct.pack("<I", 9)[:3] + struct.pack("<I", 9)[:3]
        vp8l_hdr = bytes([0x2f]) + struct.pack("<I", 31 | (31 << 14))
        body = b"WEBP" + b"VP8X" + struct.pack("<I", 10) + vp8x_body + b"VP8L" + struct.pack("<I", len(vp8l_hdr) + 1) + vp8l_hdr + b"\x00"
        (tmp / "mis.webp").write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)
        expect_err(cli, tmp, ["webp-probe", "mis.webp"], "InvalidHeader", "webp vp8x mismatch")

        # 13. PNG duplicate gAMA & sRGB
        dupg = (
            b"\x89PNG\r\n\x1a\n"
            + png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0))
            + png_chunk(b"gAMA", struct.pack(">I", 45455))
            + png_chunk(b"gAMA", struct.pack(">I", 45455))
            + png_chunk(b"IDAT", zlib.compress(b"\x00\x00\x00\x00\xff"))
            + png_chunk(b"IEND", b"")
        )
        (tmp / "dupg.png").write_bytes(dupg)
        expect_err(cli, tmp, ["png-decode", "dupg.png", "x"], "InvalidHeader", "png dup gAMA")
        dups = (
            b"\x89PNG\r\n\x1a\n"
            + png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0))
            + png_chunk(b"sRGB", b"\x00") + png_chunk(b"sRGB", b"\x00")
            + png_chunk(b"IDAT", zlib.compress(b"\x00\x00\x00\x00\xff"))
            + png_chunk(b"IEND", b"")
        )
        (tmp / "dups.png").write_bytes(dups)
        expect_err(cli, tmp, ["png-decode", "dups.png", "x"], "InvalidHeader", "png dup sRGB")

        # 14. SVG unclosed transform & bogus unit
        (tmp / "ut.svg").write_text('<svg width="10" height="10"><rect transform="translate(5" width="4" height="4"/></svg>')
        expect_err(cli, tmp, ["svg-render", "ut.svg", "x"], "InvalidData", "svg unclosed transform")
        (tmp / "bu.svg").write_text('<svg width="100bogus" height="10"></svg>')
        expect_err(cli, tmp, ["svg-render", "bu.svg", "x"], "InvalidData", "svg bogus unit")

        # 15. WAV truncated riff_size & wValidBitsPerSample=99
        w_fmt = struct.pack("<HHIIHH", 1, 1, 8000, 16000, 2, 16)
        (tmp / "tr.wav").write_bytes(b"RIFF" + struct.pack("<I", 1000000) + b"WAVEfmt " + struct.pack("<I", 16) + w_fmt + b"data" + struct.pack("<I", 0))
        expect_err(cli, tmp, ["wav-decode", "tr.wav", "x"], "Truncated", "wav riff_size")
        pcm_guid = bytes([1,0,0,0,0,0,0x10,0,0x80,0,0,0xaa,0,0x38,0x9b,0x71])
        ext_fmt = struct.pack("<HHIIHHHHI", 0xFFFE, 1, 8000, 16000, 2, 16, 22, 99, 0) + pcm_guid
        ext_body = b"WAVEfmt " + struct.pack("<I", len(ext_fmt)) + ext_fmt + b"data" + struct.pack("<I", 0)
        (tmp / "ext99.wav").write_bytes(b"RIFF" + struct.pack("<I", len(ext_body)) + ext_body)
        expect_err(cli, tmp, ["wav-decode", "ext99.wav", "x"], "InvalidHeader", "wav valid_bits=99")

        # 16. FLAC STREAMINFO total_samples=1000 with 0 frames
        si = struct.pack(">HH", 16, 16) + b"\x00" * 6 + struct.pack(">Q", (44100 << 44) | (0 << 41) | (15 << 36) | 1000) + b"\x00" * 16
        (tmp / "zero.flac").write_bytes(b"fLaC\x80\x00\x00\x22" + si)
        expect_err(cli, tmp, ["flac-decode", "zero.flac", "x"], "Truncated", "flac total_samples mismatch")

        # 17. MP3 trailing garbage
        # Valid MPEG-1 Layer III 128kbps 44.1kHz frame = 417 bytes: ff fb 90 00
        (tmp / "trail.mp3").write_bytes(bytes([0xff, 0xfb, 0x90, 0x00]) + b"\x00" * 413 + b"XYZ")
        expect_err(cli, tmp, ["mp3-probe", "trail.mp3"], "InvalidData", "mp3 trailing garbage")

        # 18. Opus unterminated trailing packet (seg=255)
        def ogg_crc(b: bytes) -> int:
            c = 0
            for x in b:
                c ^= x << 24
                for _ in range(8):
                    c = ((c << 1) ^ 0x04C11DB7) & 0xFFFFFFFF if (c & 0x80000000) else (c << 1) & 0xFFFFFFFF
            return c
        head_pkt = b"OpusHead" + bytes([1, 2, 0, 0]) + struct.pack("<I", 48000) + b"\x00\x00\x00"
        def make_ogg(pay: bytes, segs: list[int], serial: int = 1, seq: int = 0, hdr_type: int = 0) -> bytes:
            hdr = bytearray(b"OggS\x00" + bytes([hdr_type]) + struct.pack("<QIII", 0, serial, seq, 0) + bytes([len(segs)]) + bytes(segs))
            page = bytes(hdr) + pay
            c = ogg_crc(page)
            hdr[22:26] = struct.pack("<I", c)
            return bytes(hdr) + pay
        p0 = make_ogg(head_pkt, [len(head_pkt)], seq=0, hdr_type=0x02)
        tags_pkt = b"OpusTags" + b"\x00" * 8
        p1 = make_ogg(tags_pkt, [len(tags_pkt)], seq=1)
        p2 = make_ogg(b"\x00" * 255, [255], seq=2)
        (tmp / "unterm.opus").write_bytes(p0 + p1 + p2)
        expect_err(cli, tmp, ["opus-probe", "unterm.opus"], "Truncated", "opus unterminated packet")

        # 19. AVI riff_size mismatch & fake avih inside LIST movi
        fake_avih = b"avih" + struct.pack("<I", 56) + struct.pack("<14I", 33333, 0, 0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 0, 0)
        movi = b"LIST" + struct.pack("<I", 4 + len(fake_avih)) + b"movi" + fake_avih
        (tmp / "movi.avi").write_bytes(b"RIFF" + struct.pack("<I", 4 + len(movi)) + b"AVI " + movi)
        expect_err(cli, tmp, ["avi-probe", "movi.avi"], "InvalidHeader", "avi avih in movi")
        (tmp / "bigsz.avi").write_bytes(b"RIFF" + struct.pack("<I", 9999999) + b"AVI " + movi)
        expect_err(cli, tmp, ["avi-probe", "bigsz.avi"], "Truncated", "avi riff_size")

        # 20. sniff_format accuracy (html, AAC ADTS, Ogg Vorbis)
        for nm, data, want in [
            ("html", b"<html><body>hi</body></html>", b"unknown"),
            ("aac", bytes([0xff, 0xf1, 0x50, 0x80]), b"unknown"),
            ("vorb", make_ogg(b"\x01vorbis\x00\x00\x00\x00", [11]), b"unknown"),
            ("svg_ws", b"  <?xml version='1.0'?>\n<svg width='1' height='1'/>", b"svg"),
            ("opus_ok", p0, b"opus_ogg"),
        ]:
            (tmp / nm).write_bytes(data)
            r = run_cli(cli, tmp, ["sniff", nm])
            assert r.returncode == 0 and r.stdout.strip() == want, (nm, r.stdout, r.stderr)

        # 21. WebM oversized EBML PixelWidth (caught by Round 2 seeded 1M fuzz)
        (tmp / "bigdim.webm").write_bytes(b"\x1a\x45\xdf\xa3\x80\xb0\x89" + b"\x01" * 9)
        expect_err(cli, tmp, ["webm-probe", "bigdim.webm"], "InvalidHeader", "webm pixelwidth > 8B")
        (tmp / "bigdim5.webm").write_bytes(b"\x1a\x45\xdf\xa3\x80\xb0\x85\x01\x00\x00\x00\x00")
        expect_err(cli, tmp, ["webm-probe", "bigdim5.webm"], "InvalidHeader", "webm pixelwidth > u32")

    print("ALL 21 ROUND-2 REGRESSION CHECKS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
