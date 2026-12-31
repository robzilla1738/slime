#!/usr/bin/env python3
"""Blind adversarial review tests for PR #527 (D09 media codecs & media.gpu).

Written before reading packages/media/tests/test_d09_codecs_gpu.py.
"""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
MEDIA_CLI_MANIFEST = ROOT / "packages" / "media" / "tests" / "cli"
SLIME_BIN = Path(os.environ.get("SLIME_BIN", ROOT / "target" / "release" / "slime"))


def make_chunk(fourcc: bytes, payload: bytes) -> bytes:
    pad = b"\x00" if (len(payload) & 1) else b""
    return fourcc + struct.pack("<I", len(payload)) + payload + pad


def make_vp8l_header_stub(w: int, h: int, has_alpha: int = 1) -> bytes:
    bits = (w - 1) | ((h - 1) << 14) | (has_alpha << 28)
    return b"\x2f" + struct.pack("<I", bits)


def make_anim_webp(canvas_w: int, canvas_h: int, extra_chunks: list[bytes]) -> bytes:
    vp8x = struct.pack("<BBBB", 0x12, 0, 0, 0) + (canvas_w - 1).to_bytes(3, "little") + (canvas_h - 1).to_bytes(3, "little")
    anim = struct.pack("<BBBBH", 0, 0, 0, 255, 0)
    body = b"WEBP" + make_chunk(b"VP8X", vp8x) + make_chunk(b"ANIM", anim) + b"".join(extra_chunks)
    return b"RIFF" + struct.pack("<I", len(body)) + body


def make_anmf(x2: int, y2: int, w: int, h: int, dur: int, flags: int, subchunks: bytes) -> bytes:
    hdr = (
        x2.to_bytes(3, "little")
        + y2.to_bytes(3, "little")
        + (w - 1).to_bytes(3, "little")
        + (h - 1).to_bytes(3, "little")
        + dur.to_bytes(3, "little")
        + bytes([flags])
    )
    return make_chunk(b"ANMF", hdr + subchunks)


def build_sfnt(tables: dict[bytes, bytes]) -> bytes:
    tags = sorted(tables.keys())
    n = len(tags)
    header = struct.pack(">IHHHH", 0x00010000, n, 16, 0, 0)
    offset = 12 + n * 16
    records = bytearray()
    payload = bytearray()
    for tag in tags:
        raw = tables[tag]
        pad = b"\x00" * ((4 - (len(raw) % 4)) % 4)
        records.extend(struct.pack(">4sIII", tag, 0, offset, len(raw)))
        payload.extend(raw + pad)
        offset += len(raw) + len(pad)
    return header + bytes(records) + bytes(payload)


def make_simple_font(
    *,
    upem: int = 1000,
    x_min: int = 0,
    x_max: int = 100,
    y_min: int = 0,
    y_max: int = 100,
    pts: list[tuple[int, int]] | None = None,
    gsub: bytes | None = None,
    gpos: bytes | None = None,
) -> bytes:
    head = bytearray(54)
    struct.pack_into(">IIII", head, 0, 0x00010000, 0x00010000, 0, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, upem)
    struct.pack_into(">hhhh", head, 36, x_min, y_min, x_max, y_max)
    struct.pack_into(">h", head, 50, 1)  # long loca format (32-bit offsets)

    maxp = struct.pack(">IH", 0x00005000, 2)  # numGlyphs=2
    hhea = bytearray(36)
    struct.pack_into(">I", hhea, 0, 0x00010000)
    struct.pack_into(">H", hhea, 34, 2)
    hmtx = struct.pack(">HhHh", 500, 0, 600, 0)

    if pts is None:
        glyf = b""
        loca = struct.pack(">III", 0, 0, 0)
    else:
        xs = [p[0] for p in pts]
        ys = [p[1] for p in pts]
        flags = bytes([0x01] * len(pts))  # all on-curve, 16-bit deltas
        dx_bytes = bytearray()
        dy_bytes = bytearray()
        px, py = 0, 0
        for x, y in pts:
            dx_bytes.extend(struct.pack(">h", x - px))
            dy_bytes.extend(struct.pack(">h", y - py))
            px, py = x, y
        g1 = (
            struct.pack(">hhhhh", 1, x_min, y_min, x_max, y_max)
            + struct.pack(">HH", len(pts) - 1, 0)
            + flags
            + bytes(dx_bytes)
            + bytes(dy_bytes)
        )
        if len(g1) % 2:
            g1 += b"\x00"
        glyf = g1
        loca = struct.pack(">III", 0, 0, len(glyf))

    tables = {
        b"head": bytes(head),
        b"maxp": maxp,
        b"hhea": bytes(hhea),
        b"hmtx": hmtx,
        b"loca": loca,
        b"glyf": glyf,
    }
    if gsub is not None:
        tables[b"GSUB"] = gsub
    if gpos is not None:
        tables[b"GPOS"] = gpos
    return build_sfnt(tables)


class ReviewCedarD09Adversarial(unittest.TestCase):
    tmp_dir: Path
    cli_bin: Path

    @classmethod
    def setUpClass(cls) -> None:
        if not SLIME_BIN.is_file():
            raise RuntimeError(f"SLIME_BIN not found: {SLIME_BIN}")
        cls.tmp_dir = Path(tempfile.mkdtemp(prefix="d09-cedar-"))
        out_dir = cls.tmp_dir / "cli_out"
        out_dir.mkdir()
        res = subprocess.run(
            [
                str(SLIME_BIN),
                "build",
                str(MEDIA_CLI_MANIFEST),
                "--target",
                "native",
                "--release",
                "--offline",
                "--locked",
                "--out",
                str(out_dir),
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"media cli build failed:\n{res.stderr}\n{res.stdout}")
        bins = [p for p in out_dir.iterdir() if p.is_file() and os.access(p, os.X_OK)]
        if not bins:
            raise RuntimeError("media cli produced no executable")
        cls.cli_bin = bins[0]

    @classmethod
    def tearDownClass(cls) -> None:
        shutil.rmtree(cls.tmp_dir, ignore_errors=True)

    def run_cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env["SLIME_GRANT_FS_ROOT"] = str(self.tmp_dir)
        rel_args = [
            os.path.relpath(a, self.tmp_dir) if a.startswith(str(self.tmp_dir)) else a
            for a in args
        ]
        return subprocess.run(
            [str(self.cli_bin), *rel_args],
            cwd=str(self.tmp_dir),
            env=env,
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )

    def test_svg_gradient_and_text_security_and_edge_cases(self) -> None:
        blocked = [
            ("ext_fill", '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="url(https://evil.example/x#g)"/></svg>'),
            ("js_fill", '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="url(javascript:alert(1))"/></svg>'),
            ("ext_stroke", '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" stroke="url(https://evil.example/s#g)"/></svg>'),
            ("style_url", '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><defs><linearGradient id="g"><stop offset="0%" stop-color="#ff0000"/></linearGradient></defs><rect width="16" height="16" style="fill:url(#g)"/></svg>'),
            ("empty_id", '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="url(#)"/></svg>'),
            ("bad_id", '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="url(#bad!id)"/></svg>'),
            ("stop_style_url", '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><defs><linearGradient id="g"><stop offset="0%" style="stop-color:url(https://evil.example/c)"/></linearGradient></defs><rect width="16" height="16" fill="url(#g)"/></svg>'),
        ]
        for label, svg in blocked:
            src = self.tmp_dir / f"{label}.svg"
            out = self.tmp_dir / f"{label}.rgba"
            src.write_text(svg, encoding="utf-8")
            r = self.run_cli("svg-render", str(src), str(out))
            self.assertEqual(r.returncode, 1, f"{label}: expected rc=1, got {r.returncode} stderr={r.stderr}")
            self.assertIn("SecurityViolation", r.stderr, f"{label}: expected SecurityViolation, got {r.stderr}")

        # Missing gradient id and 0-stop gradient render transparently without crashing.
        for label, svg in [
            ("missing_id", '<svg width="8" height="8"><rect width="8" height="8" fill="url(#missing)"/></svg>'),
            ("zero_stop", '<svg width="8" height="8"><defs><linearGradient id="g"></linearGradient></defs><rect width="8" height="8" fill="url(#g)"/></svg>'),
            ("zero_radius", '<svg width="8" height="8"><defs><radialGradient id="rg" cx="0.5" cy="0.5" r="0"><stop offset="0%" stop-color="#ff0000"/><stop offset="100%" stop-color="#0000ff"/></radialGradient></defs><rect width="8" height="8" fill="url(#rg)"/></svg>'),
            ("defs_text", '<svg width="32" height="16"><defs><text x="0" y="12" fill="#ffffff">SECRET</text></defs></svg>'),
            ("huge_text", f'<svg width="32" height="16"><text x="1e9" y="1e9" font-size="1e9" fill="#ffffff">{"A" * 512}</text></svg>'),
        ]:
            src = self.tmp_dir / f"{label}.svg"
            out = self.tmp_dir / f"{label}.rgba"
            src.write_text(svg, encoding="utf-8")
            r = self.run_cli("svg-render", str(src), str(out))
            self.assertEqual(r.returncode, 0, f"{label}: rc={r.returncode} stderr={r.stderr}")
            raw = out.read_bytes()
            if label in ("missing_id", "zero_stop", "defs_text", "huge_text"):
                self.assertEqual(max(raw[3::4]), 0, f"{label}: expected transparent canvas")

        # Unsorted stops (100% blue before 0% red) must sort ascending.
        unsorted = self.tmp_dir / "unsorted.svg"
        unsorted_out = self.tmp_dir / "unsorted.rgba"
        unsorted.write_text(
            '<svg width="16" height="4"><defs><linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="0%">'
            '<stop offset="100%" stop-color="#0000ff"/><stop offset="0%" stop-color="#ff0000"/>'
            '</linearGradient></defs><rect width="16" height="4" fill="url(#g)"/></svg>',
            encoding="utf-8",
        )
        r = self.run_cli("svg-render", str(unsorted), str(unsorted_out))
        self.assertEqual(r.returncode, 0, r.stderr)
        px = unsorted_out.read_bytes()
        left = tuple(px[0:4])
        right = tuple(px[(15) * 4 : 16 * 4])
        self.assertGreater(left[0], left[2], f"expected red-dominant left edge, got {left}")
        self.assertGreater(right[2], right[0], f"expected blue-dominant right edge, got {right}")

    def test_webp_anmf_adversarial_bounds_and_lossy_rejection(self) -> None:
        # Out-of-bounds ANMF frame (x=2, w=4 on 4x4 canvas -> x+w=6 > 4).
        oob = make_anim_webp(4, 4, [make_anmf(1, 0, 4, 4, 100, 0, make_chunk(b"VP8L", make_vp8l_header_stub(4, 4)))])
        oob_p = self.tmp_dir / "oob.webp"
        oob_p.write_bytes(oob)
        r = self.run_cli("webp-anim", str(oob_p), str(self.tmp_dir / "oob.rgba"))
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("InvalidDimensions", r.stderr)

        # Truncated ANMF header (csize < 16).
        trunc = make_anim_webp(4, 4, [make_chunk(b"ANMF", b"\x00" * 10)])
        trunc_p = self.tmp_dir / "trunc.webp"
        trunc_p.write_bytes(trunc)
        r = self.run_cli("webp-anim", str(trunc_p), str(self.tmp_dir / "trunc.rgba"))
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("Truncated", r.stderr)

        # Lossy VP8 chunk inside ANMF must return UnsupportedCodec cleanly.
        lossy_vp8 = b"\x00\x00\x00\x9d\x01\x2a" + struct.pack("<HH", 4, 4)
        lossy = make_anim_webp(4, 4, [make_anmf(0, 0, 4, 4, 50, 0, make_chunk(b"VP8 ", lossy_vp8))])
        lossy_p = self.tmp_dir / "lossy.webp"
        lossy_p.write_bytes(lossy)
        r = self.run_cli("webp-anim", str(lossy_p), str(self.tmp_dir / "lossy.rgba"))
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("UnsupportedCodec", r.stderr)

        # ANMF without image subchunk must return InvalidData.
        empty_anmf = make_anim_webp(4, 4, [make_anmf(0, 0, 4, 4, 50, 0, b"")])
        empty_p = self.tmp_dir / "empty_anmf.webp"
        empty_p.write_bytes(empty_anmf)
        r = self.run_cli("webp-anim", str(empty_p), str(self.tmp_dir / "empty.rgba"))
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("InvalidData", r.stderr)

        # ANMF count under strict_default max_frames (1_000_000) still rejects missing image subchunk cleanly.
        many_empty = make_anim_webp(4, 4, [make_anmf(0, 0, 1, 1, 10, 0, b"")] * 130)
        tm_p = self.tmp_dir / "many_empty.webp"
        tm_p.write_bytes(many_empty)
        r = self.run_cli("webp-anim", str(tm_p), str(self.tmp_dir / "tm.rgba"))
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("InvalidData", r.stderr)

        # Truncated subchunk inside ANMF returns Truncated cleanly.
        trunc_sub = make_anim_webp(4, 4, [make_anmf(0, 0, 1, 1, 10, 0, b"VP8L\x10\x00\x00\x00\x2f")])
        ts_p = self.tmp_dir / "trunc_sub.webp"
        ts_p.write_bytes(trunc_sub)
        r = self.run_cli("webp-anim", str(ts_p), str(self.tmp_dir / "ts.rgba"))
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("Truncated", r.stderr)

    def test_opentype_rasterize_gsub_gpos_malformed_and_overflow_guards(self) -> None:
        # Zero-contour glyph (empty glyf) must fail cleanly or produce empty outline, never crash.
        empty_font = self.tmp_dir / "empty.ttf"
        empty_font.write_bytes(make_simple_font(pts=None))
        r = self.run_cli("font-rasterize", str(empty_font), "1", "16", str(self.tmp_dir / "e.rgba"))
        self.assertIn(r.returncode, (0, 1), f"unexpected crash rc={r.returncode} stderr={r.stderr}")

        # Out-of-range glyph ID fails cleanly with rc=1.
        r = self.run_cli("font-rasterize", str(empty_font), "999", "16", str(self.tmp_dir / "oor.rgba"))
        self.assertEqual(r.returncode, 1, r.stderr)

        # Negative coordinates + valid triangle rasterize cleanly.
        neg_font = self.tmp_dir / "neg.ttf"
        neg_font.write_bytes(make_simple_font(x_min=-50, x_max=50, y_min=-50, y_max=50, pts=[(-50, -50), (50, -50), (0, 50)]))
        r = self.run_cli("font-rasterize", str(neg_font), "1", "16", str(self.tmp_dir / "neg.rgba"))
        self.assertEqual(r.returncode, 0, r.stderr)

        # Malformed point far outside bbox with huge ppem/upem ratio must NOT trap on .trunc_i32().
        oob_pt_font = self.tmp_dir / "oob_pt.ttf"
        oob_pt_font.write_bytes(make_simple_font(upem=1, x_min=0, x_max=0, y_min=0, y_max=0, pts=[(0, 0), (3000, 0), (3000, 3000)]))
        r = self.run_cli("font-rasterize", str(oob_pt_font), "1", "1000000", str(self.tmp_dir / "oob_pt.rgba"))
        self.assertIn(r.returncode, (0, 1), f"unexpected trap/crash rc={r.returncode} stderr={r.stderr}")

        # Truncated GSUB and GPOS tables return rc=1 (Truncated), never panic.
        bad_gsub = self.tmp_dir / "bad_gsub.ttf"
        bad_gsub.write_bytes(make_simple_font(gsub=b"\x00\x01\x00\x00"))
        r = self.run_cli("font-gsub", str(bad_gsub), "1", "2")
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("Truncated", r.stderr)

        bad_gpos = self.tmp_dir / "bad_gpos.ttf"
        bad_gpos.write_bytes(make_simple_font(gpos=b"\x00\x01\x00\x00\x00\x0a\x00\x0a\x00\x0a"))
        r = self.run_cli("font-gpos", str(bad_gpos), "1", "2")
        self.assertEqual(r.returncode, 1, r.stderr)

        # Coverage format 2 with inverted range (start > end) returns unchanged GID cleanly.
        cov_fmt2_inv = struct.pack(">HHHHH", 2, 1, 10, 5, 0)  # start=10 > end=5
        single_sub = struct.pack(">HHh", 1, 6, 3) + cov_fmt2_inv
        lookup = struct.pack(">HHHH", 1, 0, 1, 8) + single_sub
        lookup_list = struct.pack(">HH", 1, 4) + lookup
        gsub_inv = struct.pack(">IIHHH", 0x00010000, 10, 10, 10, 10) + lookup_list
        inv_font = self.tmp_dir / "inv_cov.ttf"
        inv_font.write_bytes(make_simple_font(gsub=gsub_inv))
        r = self.run_cli("font-gsub", str(inv_font), "7")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "OK 7")

    def test_gpu_ycbcr_and_composite_boundaries(self) -> None:
        ycbcr = bytes([0, 128, 128, 255, 128, 128, 76, 85, 255, 29, 255, 107])
        yp = self.tmp_dir / "y.bin"
        yo = self.tmp_dir / "y.rgba"
        yp.write_bytes(ycbcr)
        r = self.run_cli("gpu-ycbcr-packed", str(yp), str(yo))
        self.assertEqual(r.returncode, 0, r.stderr)
        raw = yo.read_bytes()
        self.assertEqual(len(raw), 16)
        # Pre-existing `gpu.slime:69-70` subtracts 0.5f32 instead of 128.0f32/255.0f32,
        # so (0, 128, 128) is within 1 LSB of pure black (1, 0, 1, 255).
        for ch_a, ch_w in zip(raw[0:4], (0, 0, 0, 255)):
            self.assertLessEqual(abs(ch_a - ch_w), 1, f"black bias > 1 LSB: {tuple(raw[0:4])}")
        for ch_a, ch_w in zip(raw[4:8], (255, 255, 255, 255)):
            self.assertLessEqual(abs(ch_a - ch_w), 1, f"white bias > 1 LSB: {tuple(raw[4:8])}")

        # Transparent-over-transparent must return (0,0,0,0) with zero NaN.
        cp = self.tmp_dir / "c.bin"
        co = self.tmp_dir / "c.rgba"
        cp.write_bytes(bytes([0, 0, 0, 0, 0, 0, 0, 0, 10, 20, 30, 255, 200, 100, 50, 255]))
        r = self.run_cli("gpu-composite", str(cp), str(co))
        self.assertEqual(r.returncode, 0, r.stderr)
        craw = co.read_bytes()
        self.assertEqual(tuple(craw[0:4]), (0, 0, 0, 0))
        self.assertEqual(tuple(craw[4:8]), (200, 100, 50, 255))


if __name__ == "__main__":
    unittest.main()
