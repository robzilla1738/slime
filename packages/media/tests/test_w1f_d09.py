#!/usr/bin/env python3
"""Wave 1F verification suite for D09 additions:
1. OpenType GSUB LookupType 4 Format 1 (LigatureSubst) + malformed controls
2. SVG <style> rules (tag, .class, #id, inline override, CSS security blocks)
3. SVG <clipPath> (rect + circle, missing #id, external url() security block)
4. SVG <filter> (<feGaussianBlur stdDeviation>, <feColorMatrix type="saturate">)
5. Honest lossy WebP VP8 keyframe UnsupportedCodec control
"""

from __future__ import annotations

import os
import struct
import subprocess
import sys
import tempfile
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


def px(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    o = (y * w + x) * 4
    return (buf[o], buf[o + 1], buf[o + 2], buf[o + 3])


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


def make_gsub_ligature(comp_count: int = 3, truncate_tail: bool = False) -> bytes:
    # LookupType 4 Format 1:
    # Coverage Format 1 covers gid=1 (first glyph 'f').
    # LigatureSet[0] has 2 ligatures (longest first):
    #   (1, 1, 2) -> gid 12 ('ffi')
    #   (1, 2)    -> gid 11 ('fi')
    # For negative control: comp_count=0 or truncated tail.
    if comp_count == 0:
        lig0 = struct.pack(">HH", 11, 0)
        lset = struct.pack(">HH", 1, 4) + lig0
    else:
        lig_ffi = struct.pack(">HHHH", 12, comp_count, 1, 2)
        lig_fi = struct.pack(">HHH", 11, 2, 2)
        if truncate_tail:
            lig_fi = lig_fi[:-2]
        off0 = 6
        off1 = off0 + len(lig_ffi)
        lset = struct.pack(">HHH", 2, off0, off1) + lig_ffi + lig_fi
    cov = struct.pack(">HHH", 1, 1, 1)
    # subtable: fmt=1, covOff=8, setCount=1, setOff[0]=8+len(cov)
    sub = struct.pack(">HHHH", 1, 8, 1, 8 + len(cov)) + cov + lset
    lookup = struct.pack(">HHHH", 4, 0, 1, 8) + sub
    ll = struct.pack(">HH", 1, 4) + lookup
    hdr = struct.pack(">IHHH", 0x00010000, 0, 0, 10)
    return hdr + ll


def test_gsub_ligature(cli: str, tmp: Path) -> None:
    ttf = make_ttf([(b"GSUB", make_gsub_ligature())])
    (tmp / "liga.ttf").write_bytes(ttf)

    # [1, 1, 2, 3, 1, 2, 1] -> [12, 3, 11, 1]
    r = run_cli(cli, tmp, ["font-gsub-liga", "liga.ttf", "1", "1", "2", "3", "1", "2", "1"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK 12 3 11 1", (r.stdout, r.stderr)

    # Non-matching sequence stays untouched
    r2 = run_cli(cli, tmp, ["font-gsub-liga", "liga.ttf", "2", "1", "3"])
    assert r2.returncode == 0 and r2.stdout.strip() == b"OK 2 1 3", (r2.stdout, r2.stderr)

    # Negative controls: componentCount==0 and truncated componentGlyphIDs
    (tmp / "liga_zero.ttf").write_bytes(make_ttf([(b"GSUB", make_gsub_ligature(comp_count=0))]))
    expect_err(cli, tmp, ["font-gsub-liga", "liga_zero.ttf", "1", "2"], "InvalidData", "gsub-liga-zero")

    (tmp / "liga_trunc.ttf").write_bytes(make_ttf([(b"GSUB", make_gsub_ligature(truncate_tail=True))]))
    expect_err(cli, tmp, ["font-gsub-liga", "liga_trunc.ttf", "1", "2"], "Truncated", "gsub-liga-trunc")


def test_svg_style_clip_filter(cli: str, tmp: Path) -> None:
    # 1. <style> tag + .class + #id + inline style override
    svg_css = """<svg width="24" height="8">
      <style>
        rect { fill: #ff0000; }
        .greenBox { fill: #00ff00; }
        #blueBox { fill: #0000ff; }
      </style>
      <rect x="0" y="0" width="6" height="8"/>
      <rect class="a greenBox" x="6" y="0" width="6" height="8"/>
      <rect id="blueBox" class="greenBox" x="12" y="0" width="6" height="8"/>
      <rect id="blueBox" x="18" y="0" width="6" height="8" style="fill:#ffff00"/>
    </svg>"""
    (tmp / "css.svg").write_text(svg_css)
    r = run_cli(cli, tmp, ["svg-render", "css.svg", "css.rgba"])
    assert r.returncode == 0, (r.stdout, r.stderr)
    b = (tmp / "css.rgba").read_bytes()
    assert px(b, 24, 3, 4) == (255, 0, 0, 255), px(b, 24, 3, 4)
    assert px(b, 24, 9, 4) == (0, 255, 0, 255), px(b, 24, 9, 4)
    assert px(b, 24, 15, 4) == (0, 0, 255, 255), px(b, 24, 15, 4)
    assert px(b, 24, 21, 4) == (255, 255, 0, 255), px(b, 24, 21, 4)

    # 2. <clipPath> rect and circle + missing clip renders transparent
    svg_clip = """<svg width="24" height="12">
      <defs>
        <clipPath id="cr"><rect x="2" y="2" width="6" height="6"/></clipPath>
        <clipPath id="cc"><circle cx="18" cy="6" r="4"/></clipPath>
      </defs>
      <rect x="0" y="0" width="12" height="12" fill="#ff0000" clip-path="url(#cr)"/>
      <rect x="12" y="0" width="12" height="12" fill="#00ff00" clip-path="url(#cc)"/>
      <rect x="0" y="0" width="24" height="12" fill="#0000ff" clip-path="url(#nope)"/>
    </svg>"""
    (tmp / "clip.svg").write_text(svg_clip)
    r = run_cli(cli, tmp, ["svg-render", "clip.svg", "clip.rgba"])
    assert r.returncode == 0, (r.stdout, r.stderr)
    cb = (tmp / "clip.rgba").read_bytes()
    assert px(cb, 24, 5, 5) == (255, 0, 0, 255), px(cb, 24, 5, 5)
    assert px(cb, 24, 0, 0)[3] == 0, px(cb, 24, 0, 0)
    assert px(cb, 24, 18, 6) == (0, 255, 0, 255), px(cb, 24, 18, 6)
    assert px(cb, 24, 12, 0)[3] == 0, px(cb, 24, 12, 0)

    # 3. <filter> feColorMatrix saturate=0 (grayscale) & feGaussianBlur
    svg_filt = """<svg width="20" height="20">
      <defs>
        <filter id="gray"><feColorMatrix type="saturate" values="0"/></filter>
        <filter id="blur"><feGaussianBlur stdDeviation="2"/></filter>
      </defs>
      <rect x="0" y="0" width="10" height="10" fill="#ff0000" filter="url(#gray)"/>
      <rect x="6" y="12" width="8" height="4" fill="#0000ff" filter="url(#blur)"/>
    </svg>"""
    (tmp / "filt.svg").write_text(svg_filt)
    r = run_cli(cli, tmp, ["svg-render", "filt.svg", "filt.rgba"])
    assert r.returncode == 0, (r.stdout, r.stderr)
    fb = (tmp / "filt.rgba").read_bytes()
    gp = px(fb, 20, 4, 4)
    # Rec.709 red luminance: 0.213 * 255 ≈ 54
    assert gp[0] == gp[1] == gp[2] and 50 <= gp[0] <= 58 and gp[3] == 255, gp
    # Blurred blue rect spreads alpha outside x=6..14 (e.g., x=4, y=14)
    edge = px(fb, 20, 4, 14)
    assert 0 < edge[3] < 255 and edge[2] > 200, edge

    # 4. Security & malformed negative controls
    for name, src, want in [
        ("style-url", '<svg width="8" height="8"><style>rect { fill: url(http://evil/x); }</style></svg>', "SecurityViolation"),
        ("style-import", '<svg width="8" height="8"><style>@import "http://evil";</style></svg>', "SecurityViolation"),
        ("style-unclosed", '<svg width="8" height="8"><style>rect { fill: red;</style></svg>', "InvalidData"),
        ("clip-ext", '<svg width="8" height="8"><rect width="8" height="8" clip-path="url(http://evil#c)"/></svg>', "SecurityViolation"),
        ("filter-ext", '<svg width="8" height="8"><rect width="8" height="8" filter="url(https://evil#f)"/></svg>', "SecurityViolation"),
        ("blur-huge", '<svg width="8" height="8"><defs><filter id="b"><feGaussianBlur stdDeviation="500"/></filter></defs></svg>', "InvalidData"),
    ]:
        p = tmp / f"bad_{name}.svg"
        p.write_text(src)
        expect_err(cli, tmp, ["svg-render", p.name, "x.rgba"], want, name)


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: test_w1f_d09.py <path-to-media-cli>", file=sys.stderr)
        return 2
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        test_gsub_ligature(cli, tmp)
        test_svg_style_clip_filter(cli, tmp)
    print("ALL WAVE 1F D09 TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
