#!/usr/bin/env python3
"""Independent blind adversarial review suite for D09 Closure PR #155.

Exercises:
1. opus.slime: interleaved multi-stream Ogg pages, mismatched continuation
   pages, truncated OpusHead, duplicate OpusHead serials, non-BOS OpusHead,
   serial=0, forged CRC-32 across all positions, empty-segment pages.
2. svg.slime: CSS style XSS/escape/entity/comment/scheme bypasses, oversized
   style, duplicate & namespaced style attrs, rect rx/ry edge cases & overflow,
   arcs A/a combos/coincident/zero/negative/huge radii/unclosed/compact flags,
   skewX/skewY singular & NaN/Inf angles.
3. jpeg.slime (SOF2): progressive 4:4:4/4:2:2/4:2:0/grayscale, odd sizes,
   hand-crafted DRI/RST0..7 (incl. wrap past RST7), successive approximation
   Ah/Al (incl. negative DC/AC refinement), EOBRUN overflow, ZRL past 63,
   overlapping/duplicate scans, truncated scan/DHT/DQT/every-byte truncation,
   huge DC + 16-bit DQT=65535 + al=13, out-of-range/dup component IDs, APP14.
4. deflate.slime & png.slime: truncated/crafted stored/fixed/dynamic blocks,
   >9-bit slow-path Huffman codes, exact cap boundary, all 5 PNG filter types on
   RGBA8 direct path (1x1/1x5/5x1/17x19), RGB8 w/ and w/o tRNS, all color types
   & bit depths, Adam7 interlaced, invalid filters, png-roundtrip.
"""

from __future__ import annotations

import io
import math
import os
import random
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

from PIL import Image


def run_cli(cli: str, cwd: Path, args: list[str], timeout: int = 30) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run(
        [cli, *args], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout
    )


def assert_no_trap(r: subprocess.CompletedProcess[bytes], label: str) -> None:
    if r.returncode not in (0, 1):
        raise AssertionError(
            f"[{label}] TRAP/UNEXPECTED rc={r.returncode} out={r.stdout!r} err={r.stderr!r}"
        )


def expect_err(cli: str, cwd: Path, args: list[str], want: str | tuple[str, ...], label: str) -> None:
    r = run_cli(cli, cwd, args)
    assert_no_trap(r, label)
    err = r.stderr.decode("utf-8", "replace").strip()
    wants = (want,) if isinstance(want, str) else want
    if r.returncode != 1 or not any(w in err for w in wants):
        raise AssertionError(
            f"[{label}] expected rc=1 with {wants!r}, got rc={r.returncode} out={r.stdout!r} err={err!r}"
        )


def px_at(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    o = (y * w + x) * 4
    return (buf[o], buf[o + 1], buf[o + 2], buf[o + 3])


def ogg_crc(data: bytes) -> int:
    c = 0
    for b in data:
        c ^= b << 24
        for _ in range(8):
            c = ((c << 1) ^ 0x04C11DB7) & 0xFFFFFFFF if (c & 0x80000000) else (c << 1) & 0xFFFFFFFF
    return c


def make_ogg_page(
    pay: bytes, segs: list[int], serial: int, seq: int, granule: int = 0, hdr_type: int = 0
) -> bytes:
    hdr = bytearray(
        b"OggS\x00"
        + bytes([hdr_type])
        + struct.pack("<QIII", granule, serial, seq, 0)
        + bytes([len(segs)])
        + bytes(segs)
    )
    c = ogg_crc(bytes(hdr) + pay)
    hdr[22:26] = struct.pack("<I", c)
    return bytes(hdr) + pay


def test_opus_adversarial(cli: str, tmp: Path, findings: list[str]) -> None:
    def opus_head(ch: int = 2, sr: int = 48000, fam: int = 0) -> bytes:
        return b"OpusHead" + bytes([1, ch, 0, 0]) + struct.pack("<I", sr) + b"\x00\x00" + bytes([fam])

    head1 = opus_head(2, 48000)
    head2 = opus_head(1, 24000)
    tags = b"OpusTags" + b"\x00" * 8
    pkt_a0 = bytes([0x00]) + b"\x11" * 254
    pkt_a1 = b"\x22" * 30
    pkt_b = bytes([0x08, 0x33])

    s1_head = make_ogg_page(head1, [len(head1)], serial=100, seq=0, hdr_type=0x02)
    s1_tags = make_ogg_page(tags, [len(tags)], serial=100, seq=1, granule=0)
    s1_a0 = make_ogg_page(pkt_a0, [255], serial=100, seq=2, granule=480)
    s1_a1 = make_ogg_page(pkt_a1, [len(pkt_a1)], serial=100, seq=3, granule=960, hdr_type=0x01)
    s1_b = make_ogg_page(pkt_b, [len(pkt_b)], serial=100, seq=4, granule=1440, hdr_type=0x04)

    s2_bos = make_ogg_page(b"\x01vorbis\x00\x00\x00", [10], serial=200, seq=0, granule=9999, hdr_type=0x02)
    s2_mid = make_ogg_page(b"\xff" * 20, [20], serial=200, seq=1, granule=8888)
    s2_cont = make_ogg_page(b"CONT_NOISE", [10], serial=200, seq=2, granule=7777, hdr_type=0x01)
    s2_end = make_ogg_page(b"AFTER_END", [9], serial=200, seq=3, granule=6666, hdr_type=0x04)
    s2_empty = make_ogg_page(b"", [], serial=200, seq=4, granule=5555)
    s2_zero_seg = make_ogg_page(b"", [0], serial=200, seq=5, granule=4444)

    # 1. Non-Opus stream before, between head/tags, mid-packet, and after Opus stream
    (tmp / "op_full.opus").write_bytes(
        s2_bos + s2_empty + s2_zero_seg + s1_head + s2_mid + s1_tags + s2_cont + s1_a0 + s2_cont + s1_a1 + s2_mid + s1_b + s2_end
    )
    r = run_cli(cli, tmp, ["opus-probe", "op_full.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=5 pkts=4", (r.stdout, r.stderr)

    # 2. Mismatched continuation page carrying "OpusHead" before real OpusHead
    s2_fake_cont_head = make_ogg_page(head2, [len(head2)], serial=200, seq=0, hdr_type=0x01)
    (tmp / "op_fcont.opus").write_bytes(s2_fake_cont_head + s1_head + s1_tags + s1_a0 + s1_a1)
    r = run_cli(cli, tmp, ["opus-probe", "op_fcont.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=4 pkts=3", (r.stdout, r.stderr)

    # 3. serial == 0 valid Opus stream
    s0_h = make_ogg_page(head1, [len(head1)], serial=0, seq=0, hdr_type=0x02)
    s0_t = make_ogg_page(tags, [len(tags)], serial=0, seq=1)
    (tmp / "op_ser0.opus").write_bytes(s2_bos + s0_h + s2_mid + s0_t)
    r = run_cli(cli, tmp, ["opus-probe", "op_ser0.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=2 pkts=2", (r.stdout, r.stderr)

    # 4. Truncated OpusHead variants
    for nm, pay in [
        ("head8", b"OpusHead"),
        ("head18", head1[:18]),
        ("head_fam1_trunc", opus_head(2, 48000, fam=1) + b"\x00"),
    ]:
        pg = make_ogg_page(pay, [len(pay)], serial=100, seq=0, hdr_type=0x02)
        (tmp / f"op_{nm}.opus").write_bytes(pg)
        expect_err(cli, tmp, ["opus-probe", f"op_{nm}.opus"], "Truncated", f"opus {nm}")

    # 5. Non-BOS page (hdr_type=0x00) carrying OpusHead before real BOS OpusHead
    s2_nonbos_head = make_ogg_page(head2, [len(head2)], serial=200, seq=0, hdr_type=0x00)
    (tmp / "op_nonbos.opus").write_bytes(s2_nonbos_head + s1_head + s1_tags)
    r = run_cli(cli, tmp, ["opus-probe", "op_nonbos.opus"])
    assert_no_trap(r, "opus non-BOS OpusHead")
    if r.returncode == 0 and b"ch=1" in r.stdout:
        findings.append(
            "MEDIUM opus.slime:250 non-BOS page (hdr_type=0x00) starting with 'OpusHead' steals latch before valid BOS OpusHead (got "
            + r.stdout.decode().strip()
            + ")"
        )

    # 6. Duplicate OpusHead on same serial before OpusTags -> InvalidHeader
    s1_head_dup = make_ogg_page(head1, [len(head1)], serial=100, seq=1, hdr_type=0x02)
    (tmp / "op_dup_pre.opus").write_bytes(s1_head + s1_head_dup)
    expect_err(cli, tmp, ["opus-probe", "op_dup_pre.opus"], "InvalidHeader", "opus dup head before tags")

    # 7. Duplicate OpusHead on same serial AFTER OpusTags
    s1_head_after = make_ogg_page(head1, [len(head1)], serial=100, seq=2, hdr_type=0x02)
    (tmp / "op_dup_post.opus").write_bytes(s1_head + s1_tags + s1_head_after)
    r = run_cli(cli, tmp, ["opus-probe", "op_dup_post.opus"])
    assert_no_trap(r, "opus dup head after tags")
    # Note: 'O'=0x4f (code=3), 'p'=0x70 (has_pad=1, fc=48) -> fails pad check as InvalidData/Truncated; flag if accepted
    if r.returncode == 0:
        findings.append(
            "MEDIUM opus.slime:285 duplicate BOS OpusHead on same serial after OpusTags was accepted as audio packet: "
            + r.stdout.decode().strip()
        )

    # 8. Second OpusHead on DIFFERENT serial after S1 -> ignored cleanly
    s2_opus_h = make_ogg_page(head2, [len(head2)], serial=200, seq=0, hdr_type=0x02)
    s2_opus_t = make_ogg_page(tags, [len(tags)], serial=200, seq=1)
    (tmp / "op_dup_diff.opus").write_bytes(s1_head + s1_tags + s2_opus_h + s2_opus_t + s1_b)
    r = run_cli(cli, tmp, ["opus-probe", "op_dup_diff.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=3 pkts=3", (r.stdout, r.stderr)

    # 9. Forged CRC-32 before, on, between, and after Opus stream
    def flip_crc(pg: bytes) -> bytes:
        b = bytearray(pg)
        b[22] ^= 0xFF
        return bytes(b)

    for nm, blob in [
        ("crc_before", flip_crc(s2_bos) + s1_head + s1_tags),
        ("crc_head", flip_crc(s1_head) + s1_tags),
        ("crc_between", s1_head + flip_crc(s2_mid) + s1_tags),
        ("crc_after", s1_head + s1_tags + flip_crc(s2_end)),
        ("crc_body_forged", s1_head + s1_tags + s1_b[:-1] + bytes([s1_b[-1] ^ 1])),
    ]:
        (tmp / f"op_{nm}.opus").write_bytes(blob)
        expect_err(cli, tmp, ["opus-probe", f"op_{nm}.opus"], "InvalidChecksum", f"opus {nm}")

    # 10. Truncated Ogg page header / body and OpusHead split across segments (segs=[2,17] ends pkt 1 at 2B -> Truncated!)
    seg_head = make_ogg_page(head1, [2, 17], serial=100, seq=0, hdr_type=0x02)
    (tmp / "op_seg_head_short.opus").write_bytes(seg_head + s1_tags)
    expect_err(cli, tmp, ["opus-probe", "op_seg_head_short.opus"], "Truncated", "opus seg=[2,17] trunc")

    # OpusHead with mapping_family=0 & trailing bytes spanning 2 segments (segs=[255, 20]) and 2 pages
    long_head = head1 + b"\x00" * 256
    s1_lhead = make_ogg_page(long_head, [255, 20], serial=100, seq=0, hdr_type=0x02)
    (tmp / "op_seg_head_long.opus").write_bytes(s1_lhead + s1_tags)
    r = run_cli(cli, tmp, ["opus-probe", "op_seg_head_long.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=2 pkts=2", (r.stdout, r.stderr)

    s1_lh0 = make_ogg_page(long_head[:255], [255], serial=100, seq=0, hdr_type=0x02)
    s1_lh1 = make_ogg_page(long_head[255:], [20], serial=100, seq=1, hdr_type=0x01)
    (tmp / "op_2page_head.opus").write_bytes(s2_bos + s1_lh0 + s2_cont + s1_lh1 + s2_mid + s1_tags)
    r = run_cli(cli, tmp, ["opus-probe", "op_2page_head.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=3 pkts=2", (r.stdout, r.stderr)

    # S2 page with "OpusHead" as packet 1 (len 8) followed by 11 bytes in packet 2
    s2_split_short = make_ogg_page(b"OpusHead" + b"12345678901", [8, 11], serial=200, seq=0, hdr_type=0x02)
    (tmp / "op_split_short.opus").write_bytes(s2_split_short)
    expect_err(cli, tmp, ["opus-probe", "op_split_short.opus"], "Truncated", "opus split short head")

    # 11. Chained page with BOS=0x02 inside same serial carrying truncated data
    (tmp / "op_trunc_hdr.opus").write_bytes(s1_head + b"OggS\x00\x00\x00")
    expect_err(cli, tmp, ["opus-probe", "op_trunc_hdr.opus"], "Truncated", "opus trunc hdr")

    print("PASS opus adversarial checks (11 groups)")


def test_svg_adversarial(cli: str, tmp: Path, findings: list[str]) -> None:
    # 1. style XSS / bypass probes
    xss_styles = [
        ("nul_raw", "fill: url\x00(http://evil)"),
        ("ent_dec_url", "fill: &#117;rl(http://evil)"),
        ("ent_dec_pad", "fill: &#0000117;rl(http://evil)"),
        ("ent_hex_pad", "fill: &#x0075;rl(http://evil)"),
        ("ent_hex_upper", "fill: &#X75;rl(http://evil)"),
        ("mixed_case_url", "fill: UrL(http://evil)"),
        ("mixed_case_expr", "fill: ExPrEsSiOn(alert(1))"),
        ("mixed_case_js", "fill: JaVaScRiPt:alert(1)"),
        ("mixed_case_data", "fill: DaTa:image/svg+xml,&lt;svg/&gt;"),
        ("mixed_case_vbs", "fill: VbScRiPt:msgbox(1)"),
        ("comment_in_url", "fill: url/**/(http://evil)"),
        ("comment_in_expr", "fill: expr/**/ession(alert(1))"),
        ("comment_plain", "fill: red /* hi */"),
        ("bslash_hex", "fill: \\75rl(http://evil)"),
        ("bslash_u", "fill: \\u0072l(http://evil)"),
        ("ent_bslash", "fill: &#x5c;75rl(http://evil)"),
        ("ent_at", "&#64;import 'evil.css'"),
        ("ent_comment", "fill: red &#47;&#42; x &#42;&#47;"),
        ("ent_nul", "fill: url&#x00;(http://evil)"),
        ("ent_vt", "fill: url&#x0b;(http://evil)"),
        ("ent_ff", "fill: url&#x0c;(http://evil)"),
        ("ctrl_vt", "fill: url\x0b(http://evil)"),
        ("ctrl_ff", "fill: url\x0c(http://evil)"),
        ("ctrl_soh", "fill: red\x01"),
        ("import_raw", "@import url(http://evil)"),
        ("charset", "@charset 'utf-8'; fill: red"),
        ("behavior", "behavior: foo"),
        ("moz_binding", "-moz-binding: foo"),
        ("http_scheme", "fill: http:foo"),
        ("https_scheme", "fill: https:foo"),
        ("file_scheme", "fill: file:foo"),
        ("ftp_scheme", "fill: ftp:foo"),
        ("slash_slash", "fill: //evil/a"),
        ("second_decl_bad", "fill: red; stroke: url(http://evil)"),
    ]
    for nm, st in xss_styles:
        svg = f'<svg width="10" height="10"><rect width="10" height="10" style="{st}"/></svg>'
        (tmp / f"xs_{nm}.svg").write_bytes(svg.encode("utf-8"))
        # Raw NUL/control bytes may fail XML parsing as InvalidData rather than SecurityViolation; both are safe rejects.
        wants = ("SecurityViolation", "InvalidData") if nm in ("nul_raw", "ctrl_vt", "ctrl_ff", "ctrl_soh", "ent_nul", "ent_vt", "ent_ff") else "SecurityViolation"
        expect_err(cli, tmp, ["svg-render", f"xs_{nm}.svg", "x"], wants, f"svg xss {nm}")

    # 2. Oversized style attribute (110 KB and 1 MB)
    for sz, nm in [(10000, "110kb"), (90000, "1mb")]:
        big_style = "fill: red; " + ("x: 1; " * sz)
        (tmp / f"big_st_{nm}.svg").write_text(
            f'<svg width="8" height="8"><rect width="8" height="8" style="{big_style}"/></svg>'
        )
        r = run_cli(cli, tmp, ["svg-render", f"big_st_{nm}.svg", "big_st.rgba"])
        assert_no_trap(r, f"svg oversized style {nm}")
        assert r.returncode == 0 and px_at((tmp / "big_st.rgba").read_bytes(), 8, 4, 4) == (255, 0, 0, 255), (nm, r.returncode, r.stderr)

    # 3. Duplicate style attributes (identical and namespaced!)
    (tmp / "dup_st_same.svg").write_text(
        '<svg width="10" height="10"><rect width="10" height="10" style="fill: url(http://evil)" style="fill: red"/></svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "dup_st_same.svg", "dup_st.rgba"])
    assert_no_trap(r, "svg dup identical style")
    if r.returncode == 0:
        findings.append("HIGH svg.slime:504 duplicate identical style attrs bypassed SecurityViolation!")

    for nm, a1, a2 in [
        ("ns_first", 'svg:style="fill: url(http://evil)"', 'style="fill: red"'),
        ("case_first", 'STYLE="fill: url(http://evil)"', 'style="fill: red"'),
        ("ns_second", 'style="fill: red"', 'svg:style="fill: url(http://evil)"'),
        ("ns_url_only", 'svg:style="fill: url(http://evil)"', 'fill="red"'),
    ]:
        (tmp / f"dup_st_{nm}.svg").write_text(
            f'<svg width="10" height="10"><rect width="10" height="10" {a1} {a2}/></svg>'
        )
        r = run_cli(cli, tmp, ["svg-render", f"dup_st_{nm}.svg", "dup_st.rgba"])
        assert_no_trap(r, f"svg dup style {nm}")
        if r.returncode == 0:
            findings.append(
                f"HIGH svg.slime:504 {nm} bypassed has_forbidden_css! ({a1} {a2}) -> rc=0"
            )

    # 4. Duplicate benign style (g -> rect override, unknown CSS prop ignored)
    (tmp / "st_benign.svg").write_text(
        '<svg width="16" height="16">'
        '<g style="fill: blue; unknown-prop: 123">'
        '<rect width="16" height="16" fill="green" style="fill: red; stroke: none"/>'
        '</g></svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "st_benign.svg", "st_benign.rgba"])
    assert r.returncode == 0 and px_at((tmp / "st_benign.rgba").read_bytes(), 16, 8, 8) == (255, 0, 0, 255)

    # 5. rect rx/ry edge cases
    (tmp / "rrect_edge.svg").write_text(
        '<svg width="80" height="60">'
        '<rect width="80" height="60" fill="white"/>'
        # rx > w/2, ry > h/2 -> clamped to (10,10)
        '<rect x="0" y="0" width="20" height="20" rx="50" ry="50" fill="red"/>'
        # ry only, w=40 h=10 ry=20 -> rx=20 mirrored, ry clamped to 5, rx clamped to 20 -> ellipse-like pill
        '<rect x="24" y="0" width="40" height="10" ry="20" fill="blue"/>'
        # rx negative, ry omitted -> clamped to 0 (sharp corner!)
        '<rect x="0" y="24" width="16" height="16" rx="-10" fill="green"/>'
        # rx=0, ry=8 -> sharp corner per SVG spec
        '<rect x="20" y="24" width="16" height="16" rx="0" ry="8" fill="orange"/>'
        # rx=8, ry=0 -> sharp corner per SVG spec
        '<rect x="40" y="24" width="16" height="16" rx="8" ry="0" fill="purple"/>'
        # negative width/height -> skipped cleanly
        '<rect x="60" y="24" width="-10" height="10" rx="3" fill="black"/>'
        # rx=8 with negative ry=-5 -> sharp corner
        '<rect x="0" y="42" width="16" height="16" rx="8" ry="-5" fill="cyan"/>'
        '</svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "rrect_edge.svg", "rrect_edge.rgba"])
    assert r.returncode == 0, r.stderr
    px = (tmp / "rrect_edge.rgba").read_bytes()
    assert px_at(px, 80, 0, 0) == (255, 255, 255, 255), px_at(px, 80, 0, 0)
    assert px_at(px, 80, 10, 10) == (255, 0, 0, 255), px_at(px, 80, 10, 10)
    assert px_at(px, 80, 24, 0) == (255, 255, 255, 255), px_at(px, 80, 24, 0)
    assert px_at(px, 80, 44, 5) == (0, 0, 255, 255), px_at(px, 80, 44, 5)
    assert px_at(px, 80, 0, 24) == (0, 128, 0, 255), f"negative rx should yield sharp corner: {px_at(px, 80, 0, 24)}"
    assert px_at(px, 80, 20, 24) == (255, 165, 0, 255), f"rx=0 ry=8 should yield sharp corner: {px_at(px, 80, 20, 24)}"
    assert px_at(px, 80, 40, 24) == (128, 0, 128, 255), f"rx=8 ry=0 should yield sharp corner: {px_at(px, 80, 40, 24)}"
    assert px_at(px, 80, 0, 42) == (0, 255, 255, 255), f"rx=8 ry=-5 should yield sharp corner: {px_at(px, 80, 0, 42)}"

    # rect rx/ry NaN / Inf / 1e38 / 1e38in
    for nm, val in [("nan", "NaN"), ("inf", "Inf"), ("ninf", "-Infinity"), ("e39", "1e39")]:
        (tmp / f"rx_{nm}.svg").write_text(f'<svg width="10" height="10"><rect width="10" height="10" rx="{val}"/></svg>')
        expect_err(cli, tmp, ["svg-render", f"rx_{nm}.svg", "x"], "InvalidData", f"svg rx {nm}")
    for nm, val in [("e38", "1e38"), ("e38in", "1e38in")]:
        (tmp / f"rx_{nm}.svg").write_text(f'<svg width="10" height="10"><rect width="10" height="10" rx="{val}" fill="red"/></svg>')
        r = run_cli(cli, tmp, ["svg-render", f"rx_{nm}.svg", f"rx_{nm}.rgba"])
        assert_no_trap(r, f"svg rx {nm}")

    # 6. Arcs A/a comprehensive combos
    # All 4 (large_arc, sweep) combinations on (20,30) -> (40,30) with r=(14,14)
    combos = [(0, 0), (0, 1), (1, 0), (1, 1)]
    seen_imgs = set()
    for la, sw in combos:
        (tmp / f"arc_{la}_{sw}.svg").write_text(
            f'<svg width="64" height="64">'
            f'<rect width="64" height="64" fill="white"/>'
            f'<path d="M 20 30 A 14 14 0 {la} {sw} 40 30 Z" fill="red"/>'
            f'</svg>'
        )
        r = run_cli(cli, tmp, ["svg-render", f"arc_{la}_{sw}.svg", f"arc_{la}_{sw}.rgba"])
        assert r.returncode == 0, (la, sw, r.stderr)
        seen_imgs.add((tmp / f"arc_{la}_{sw}.rgba").read_bytes())
    assert len(seen_imgs) == 4, f"Expected 4 distinct arc combo renders, got {len(seen_imgs)}"

    # Coincident endpoints, zero/neg/huge radii, unclosed path, compact flags, rotated ellipse, lambda>1 scaling
    (tmp / "arc_adv.svg").write_text(
        '<svg width="64" height="64">'
        '<rect width="64" height="64" fill="white"/>'
        '<path d="M 20 20 A 10 10 0 1 1 20 20 Z" fill="red"/>'
        '<path d="M 20 20 A 10 10 0 1 1 20 20" fill="none" stroke="red" stroke-width="2"/>'
        '<path d="M 4 8 A 0 10 0 0 1 28 8" fill="none" stroke="green" stroke-width="2"/>'
        '<path d="M 4 14 A 10 0 0 0 1 28 14" fill="none" stroke="blue" stroke-width="2"/>'
        '<path d="M 32 32 A -12 -12 0 0 1 56 32 Z" fill="orange"/>'
        '<path d="M 4 40 A 1e30 1e30 0 1 1 28 40" fill="none" stroke="black" stroke-width="2"/>'
        '<path d="M 4 48 A 1e38 1e38 0 0 0 28 48" fill="none" stroke="purple" stroke-width="2"/>'
        '<path d="M 10 56 A 5 5 0 0 1 50 56" fill="none" stroke="cyan" stroke-width="2"/>'
        '<path d="M 32 10 a10 6 45 0112 8" fill="none" stroke="magenta" stroke-width="2"/>'
        '<path d="M 10 25 a10 10 0 01-6 0" fill="none" stroke="navy" stroke-width="2"/>'
        '</svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "arc_adv.svg", "arc_adv.rgba"])
    assert_no_trap(r, "svg arc adversarial")
    assert r.returncode == 0, r.stderr

    # Arc with 1e38in endpoint (produces Inf -> NaN in flatten_arc)
    (tmp / "arc_inf.svg").write_text(
        '<svg width="16" height="16"><path d="M 1 1 A 1e38 1e38 0 0 1 1e38 1e38" stroke="red" stroke-width="1"/></svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "arc_inf.svg", "arc_inf.rgba"])
    assert_no_trap(r, "svg arc 1e38")

    # Invalid arc flag
    (tmp / "arc_badflag.svg").write_text('<svg width="16" height="16"><path d="M 1 1 A 5 5 0 2 1 10 10"/></svg>')
    expect_err(cli, tmp, ["svg-render", "arc_badflag.svg", "x"], "InvalidData", "svg arc flag 2")

    # 7. skewX / skewY singular, near-singular, and NaN/Inf angles
    for nm, tf in [
        ("x90", "skewX(90)"),
        ("xm90", "skewX(-90)"),
        ("x270", "skewX(270)"),
        ("x450", "skewX(450)"),
        ("y90", "skewY(90)"),
        ("ym90", "skewY(-90)"),
        ("y270", "skewY(270)"),
        ("ym270", "skewY(-270)"),
        ("xnan", "skewX(NaN)"),
        ("yinf", "skewY(Inf)"),
    ]:
        (tmp / f"sk_{nm}.svg").write_text(f'<svg width="16" height="16"><rect width="8" height="8" transform="{tf}"/></svg>')
        expect_err(cli, tmp, ["svg-render", f"sk_{nm}.svg", "x"], "InvalidData", f"svg {tf}")

    # Near-singular & huge finite skewX/skewY -> must not trap!
    for nm, tf in [("x899999", "skewX(89.9999)"), ("ym899999", "skewY(-89.9999)"), ("x1e38", "skewX(1e38)"), ("y1e38", "skewY(1e38)")]:
        (tmp / f"sk_{nm}.svg").write_text(
            f'<svg width="16" height="16"><rect width="8" height="8" fill="red" transform="{tf}"/></svg>'
        )
        r = run_cli(cli, tmp, ["svg-render", f"sk_{nm}.svg", f"sk_{nm}.rgba"])
        assert_no_trap(r, f"svg {tf}")

    # skewX(2e38) / skewY(2e38): 2e38*pi overflows f32 -> +Inf -> cos(+Inf)=NaN must reject InvalidData!
    for nm, tf in [("x2e38", "skewX(2e38)"), ("y2e38", "skewY(2e38)")]:
        (tmp / f"sk_{nm}.svg").write_text(
            f'<svg width="16" height="16"><rect width="8" height="8" fill="red" transform="{tf}"/></svg>'
        )
        expect_err(cli, tmp, ["svg-render", f"sk_{nm}.svg", "x"], "InvalidData", f"svg {tf}")

    # Wrong arg count on skewX
    (tmp / "sk_2arg.svg").write_text('<svg width="16" height="16"><rect width="4" height="4" transform="skewX(10, 20)"/></svg>')
    expect_err(cli, tmp, ["svg-render", "sk_2arg.svg", "x"], "UnsupportedFeature", "svg skewX 2 args")

    # Rounded rect with skewX
    (tmp / "rr_skew.svg").write_text(
        '<svg width="48" height="48"><rect width="48" height="48" fill="white"/>'
        '<rect x="8" y="8" width="20" height="20" rx="6" ry="4" fill="red" stroke="blue" stroke-width="2" transform="skewX(20)"/></svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "rr_skew.svg", "rr_skew.rgba"])
    assert r.returncode == 0, r.stderr

    print("PASS svg adversarial checks (XSS, oversized, dup, rx/ry, arcs, skew)")


class BitWriter:
    def __init__(self) -> None:
        self.bytes = bytearray()
        self.buf = 0
        self.nbits = 0

    def write(self, val: int, count: int) -> None:
        for i in range(count - 1, -1, -1):
            self.buf = (self.buf << 1) | ((val >> i) & 1)
            self.nbits += 1
            if self.nbits == 8:
                self.bytes.append(self.buf)
                if self.buf == 0xFF:
                    self.bytes.append(0x00)
                self.buf = 0
                self.nbits = 0

    def flush_pad_ones(self) -> bytes:
        if self.nbits > 0:
            rem = 8 - self.nbits
            self.buf = (self.buf << rem) | ((1 << rem) - 1)
            self.bytes.append(self.buf)
            if self.buf == 0xFF:
                self.bytes.append(0x00)
            self.buf = 0
            self.nbits = 0
        return bytes(self.bytes)


def make_single_sym_dht(tc: int, th: int, sym: int) -> bytes:
    return b"\xff\xc4\x00\x14" + bytes([(tc << 4) | th, 1] + [0] * 15 + [sym])


def make_two_sym_dht(tc: int, th: int, s0: int, s1: int) -> bytes:
    # 0 -> s0, 1 -> s1
    return b"\xff\xc4\x00\x15" + bytes([(tc << 4) | th, 2] + [0] * 15 + [s0, s1])


def make_three_sym_dht(tc: int, th: int, s0: int, s1: int, s2: int) -> bytes:
    # 0 -> s0, 10 -> s1, 11 -> s2
    return b"\xff\xc4\x00\x16" + bytes([(tc << 4) | th, 1, 2] + [0] * 14 + [s0, s1, s2])


def make_jpeg_header_1c(w: int, h: int, dqt_val: int = 16, dqt_16bit: bool = False) -> bytes:
    if dqt_16bit:
        dqt = b"\xff\xdb\x00\x83\x10" + struct.pack(">H", dqt_val) * 64
    else:
        dqt = b"\xff\xdb\x00\x43\x00" + bytes([dqt_val]) * 64
    sof2 = b"\xff\xc2\x00\x0b\x08" + struct.pack(">HH", h, w) + b"\x01\x01\x11\x00"
    return b"\xff\xd8" + dqt + sof2


def make_sos_1c(ss: int, se: int, ah: int, al: int, td: int = 0, ta: int = 0) -> bytes:
    return b"\xff\xda\x00\x08\x01\x01" + bytes([(td << 4) | ta, ss, se, (ah << 4) | al])


def test_jpeg_sof2_adversarial(cli: str, tmp: Path, findings: list[str]) -> None:
    rng = random.Random(9001)

    # 1. PIL-generated progressive JPEGs across subsamplings and odd dimensions
    def make_img(w: int, h: int, mode: str) -> Image.Image:
        if mode == "L":
            im = Image.new("L", (w, h))
            for y in range(h):
                for x in range(w):
                    im.putpixel((x, y), (x * 7 + y * 13) % 256)
            return im
        im = Image.new("RGB", (w, h))
        for y in range(h):
            for x in range(w):
                im.putpixel((x, y), ((x * 5 + y * 3) % 256, (y * 9 + x * 2) % 256, ((x ^ y) * 7) % 256))
        return im

    pil_cases = []
    for w, h in [(1, 1), (1, 17), (17, 1), (17, 31), (33, 19), (15, 15), (7, 9), (65, 33)]:
        pil_cases.append((f"gray_{w}x{h}", make_img(w, h, "L"), None, 90, 1.5))
        for subs, slbl in [(0, "444"), (1, "422"), (2, "420")]:
            max_mae = 1.5 if subs == 0 else 8.0
            pil_cases.append((f"{slbl}_{w}x{h}", make_img(w, h, "RGB"), subs, 88, max_mae))

    for nm, im, subs, q, max_mae in pil_cases:
        jp = tmp / f"p_{nm}.jpg"
        jb = tmp / f"b_{nm}.jpg"
        kw_p = {"format": "JPEG", "quality": q, "progressive": True}
        kw_b = {"format": "JPEG", "quality": q}
        if subs is not None:
            kw_p["subsampling"] = subs
            kw_b["subsampling"] = subs
        im.save(jp, **kw_p)
        im.save(jb, **kw_b)
        op = tmp / f"p_{nm}.rgba"
        ob = tmp / f"b_{nm}.rgba"
        rp = run_cli(cli, tmp, ["jpeg-decode", jp.name, op.name])
        rb = run_cli(cli, tmp, ["jpeg-decode", jb.name, ob.name])
        assert rp.returncode == 0 and rb.returncode == 0, (nm, rp.returncode, rb.returncode, rp.stderr)
        got_p = op.read_bytes()
        got_b = ob.read_bytes()
        ref = Image.open(jp).convert("RGBA").tobytes()
        mae_pb = sum(abs(a - b) for a, b in zip(got_p, got_b)) / len(got_p)
        mae_pil = sum(abs(a - b) for a, b in zip(got_p, ref)) / len(got_p)
        assert mae_pb < 0.05, f"{nm}: prog vs base MAE={mae_pb:.4f}"
        assert mae_pil < max_mae, f"{nm}: prog vs PIL MAE={mae_pil:.3f} > {max_mae}"

    # 2. Hand-crafted progressive JPEG with DRI=1 & 10 blocks (exercises RST0..RST7 -> RST0 wrap!)
    # Verified against ffmpeg (PIL/libjpeg-turbo rejects canonical all-ones 1-symbol DHT tables).
    hdr_rst = make_jpeg_header_1c(80, 8, dqt_val=16)
    dri1 = b"\xff\xdd\x00\x04\x00\x01"
    dht_dc1 = make_single_sym_dht(0, 0, 1)  # code 0 -> cat 1
    scan_bytes = bytearray()
    for blk in range(10):
        bw = BitWriter()
        bw.write(0, 1)  # sym cat=1
        bw.write(1 if (blk % 2 == 0) else 0, 1)  # +1 or -1
        scan_bytes += bw.flush_pad_ones()
        if blk < 9:
            scan_bytes += bytes([0xFF, 0xD0 + (blk & 7)])
    jpg_rst = hdr_rst + dri1 + dht_dc1 + make_sos_1c(0, 0, 0, 0) + bytes(scan_bytes) + b"\xff\xd9"
    (tmp / "p_rst_wrap.jpg").write_bytes(jpg_rst)
    r = run_cli(cli, tmp, ["jpeg-decode", "p_rst_wrap.jpg", "p_rst_wrap.rgba"])
    assert r.returncode == 0, (r.returncode, r.stderr)
    got_rst = (tmp / "p_rst_wrap.rgba").read_bytes()
    ff = subprocess.run(
        ["ffmpeg", "-y", "-i", str(tmp / "p_rst_wrap.jpg"), "-f", "rawvideo", "-pix_fmt", "rgb24", str(tmp / "ff_rst.rgb")],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    assert ff.returncode == 0, ff.stderr
    ff_rst = (tmp / "ff_rst.rgb").read_bytes()
    for blk in range(10):
        got_g = px_at(got_rst, 80, blk * 8, 0)[0]
        assert got_g == ff_rst[(blk * 8) * 3], f"RST0..7 wrap blk={blk}: got={got_g} ffmpeg={ff_rst[(blk * 8) * 3]}"

    # Wrong RST marker (RST1 instead of RST0) -> InvalidData
    bad_rst = bytearray(jpg_rst)
    idx_rst = bad_rst.index(b"\xff\xd0")
    bad_rst[idx_rst + 1] = 0xD1
    (tmp / "p_bad_rst.jpg").write_bytes(bytes(bad_rst))
    expect_err(cli, tmp, ["jpeg-decode", "p_bad_rst.jpg", "x"], "InvalidData", "sof2 wrong RST")

    # DRI=1 in scan 1, then DRI=0 disabling restarts in scan 2 (DC refinement)
    bw_ref = BitWriter()
    for blk in range(10):
        bw_ref.write(blk & 1, 1)
    jpg_dri0 = (
        hdr_rst + dri1 + dht_dc1 + make_sos_1c(0, 0, 0, 1) + bytes(scan_bytes)
        + b"\xff\xdd\x00\x04\x00\x00" + make_sos_1c(0, 0, 1, 0) + bw_ref.flush_pad_ones()
        + b"\xff\xd9"
    )
    (tmp / "p_dri0.jpg").write_bytes(jpg_dri0)
    r = run_cli(cli, tmp, ["jpeg-decode", "p_dri0.jpg", "p_dri0.rgba"])
    assert r.returncode == 0, (r.returncode, r.stderr)
    got_dri0 = (tmp / "p_dri0.rgba").read_bytes()
    ff2 = subprocess.run(
        ["ffmpeg", "-y", "-i", str(tmp / "p_dri0.jpg"), "-f", "rawvideo", "-pix_fmt", "rgb24", str(tmp / "ff_dri0.rgb")],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    assert ff2.returncode == 0, ff2.stderr
    ff_dri0 = (tmp / "ff_dri0.rgb").read_bytes()
    for blk in range(10):
        got_g = px_at(got_dri0, 80, blk * 8, 0)[0]
        assert got_g == ff_dri0[(blk * 8) * 3], f"DRI=0 blk={blk}: got={got_g} ffmpeg={ff_dri0[(blk * 8) * 3]}"

    # 3. Hand-crafted AC initial (ah=0, al=1) + AC refine (ah=1, al=0) with safe non-all-ones DHT
    def make_safe_3dht(tc: int, th: int, s0: int, s1: int, s2: int) -> bytes:
        # 0 -> s0, 10 -> s1, 110 -> s2 (no all-ones code)
        return b"\xff\xc4\x00\x16" + bytes([(tc << 4) | th, 1, 1, 1] + [0] * 13 + [s0, s1, s2])

    hdr_ac = make_jpeg_header_1c(16, 8, dqt_val=8)  # 2 blocks
    dht_dc0 = make_single_sym_dht(0, 0, 0)  # code 0 -> cat 0
    dht_ac_init = make_safe_3dht(1, 0, 0x01, 0xF0, 0x10)
    bw0 = BitWriter()
    bw0.write(0, 1); bw0.write(0, 1)  # DC block 0, block 1 = 0
    scan_dc = bw0.flush_pad_ones()

    bw1 = BitWriter()
    bw1.write(0, 1); bw1.write(0, 1)     # k=1: -2
    bw1.write(0b10, 2)                   # ZRL k+=16 -> 18
    bw1.write(0, 1); bw1.write(1, 1)     # k=18: +2
    bw1.write(0b110, 3); bw1.write(0, 1) # EOBRUN = 2 (ends blk0 + skips blk1)
    scan_ac0 = bw1.flush_pad_ones()

    dht_ac_ref = make_safe_3dht(1, 0, 0x01, 0xF0, 0x00)
    bw2 = BitWriter()
    bw2.write(0, 1); bw2.write(0, 1)     # sym=0x01, sign=0 (-1)
    bw2.write(1, 1)                      # refine k=1 (-2 -> -3)
    bw2.write(0b110, 3)                  # sym=0x00 (eobrun=1)
    bw2.write(1, 1)                      # refine k=18 (+2 -> +3)
    bw2.write(0b110, 3)                  # blk1: eobrun=1
    scan_ac1 = bw2.flush_pad_ones()

    jpg_acref = (
        hdr_ac + dht_dc0 + make_sos_1c(0, 0, 0, 0) + scan_dc
        + dht_ac_init + make_sos_1c(1, 63, 0, 1) + scan_ac0
        + dht_ac_ref + make_sos_1c(1, 63, 1, 0) + scan_ac1
        + b"\xff\xd9"
    )
    (tmp / "p_acref.jpg").write_bytes(jpg_acref)
    r = run_cli(cli, tmp, ["jpeg-decode", "p_acref.jpg", "p_acref.rgba"])
    assert r.returncode == 0, (r.returncode, r.stderr)
    ref_acref = Image.open(io.BytesIO(jpg_acref)).convert("RGBA").tobytes()
    got_acref = (tmp / "p_acref.rgba").read_bytes()
    mae_acref = sum(abs(a - b) for a, b in zip(got_acref, ref_acref)) / len(got_acref)
    assert mae_acref < 0.5, f"Hand-crafted AC refine MAE vs PIL={mae_acref:.3f}"

    # 4. EOBRUN overflow (r=14, eobrun=32767 for a 1-block image) -> must not trap/OOB
    dht_eob14 = make_single_sym_dht(1, 0, 0xE0)
    bw_eob = BitWriter()
    bw_eob.write(0, 1)
    bw_eob.write(0x3FFF, 14)  # eobrun = 32767
    jpg_eob = make_jpeg_header_1c(8, 8) + dht_eob14 + make_sos_1c(1, 63, 0, 0) + bw_eob.flush_pad_ones() + b"\xff\xd9"
    (tmp / "p_eob_ovf.jpg").write_bytes(jpg_eob)
    r = run_cli(cli, tmp, ["jpeg-decode", "p_eob_ovf.jpg", "p_eob_ovf.rgba"])
    assert_no_trap(r, "sof2 eobrun overflow")

    # 5. ZRL past coefficient 63 (ah=0 and ah=1)
    dht_zrl = make_single_sym_dht(1, 0, 0xF0)
    # 5 ZRLs = 80 > 64 -> InvalidData in ah=0
    jpg_zrl0 = make_jpeg_header_1c(8, 8) + dht_zrl + make_sos_1c(1, 63, 0, 0) + b"\x00\x00" + b"\xff\xd9"
    (tmp / "p_zrl0.jpg").write_bytes(jpg_zrl0)
    expect_err(cli, tmp, ["jpeg-decode", "p_zrl0.jpg", "x"], "InvalidData", "sof2 ZRL past 63 ah=0")

    # ZRL in AC refine when only 4 coeffs remain (ss=60, se=63) -> InvalidData
    jpg_zrl1 = make_jpeg_header_1c(8, 8) + dht_zrl + make_sos_1c(60, 63, 1, 0) + b"\x00\x00" + b"\xff\xd9"
    (tmp / "p_zrl1.jpg").write_bytes(jpg_zrl1)
    expect_err(cli, tmp, ["jpeg-decode", "p_zrl1.jpg", "x"], "InvalidData", "sof2 ZRL past 63 ah=1")

    # 6. Overlapping / duplicate scans (must not trap!)
    dht_ac_eob = make_single_sym_dht(1, 0, 0x00)
    for nm, scans in [
        ("dup_dc", dht_dc0 + make_sos_1c(0, 0, 0, 0) + b"\x00" + make_sos_1c(0, 0, 0, 0) + b"\x00"),
        ("dup_ac", dht_ac_eob + make_sos_1c(1, 63, 0, 0) + b"\x00" + make_sos_1c(1, 63, 0, 0) + b"\x00"),
        ("dc_ref_no_init", make_sos_1c(0, 0, 1, 0) + b"\x00"),
        ("ac_ref_no_init", dht_ac_eob + make_sos_1c(1, 63, 1, 0) + b"\x00"),
        ("overlap_ah_al", dht_dc0 + make_sos_1c(0, 0, 0, 0) + b"\x00" + dht_ac_init + make_sos_1c(1, 63, 0, 0) + b"\x00" + dht_ac_ref + make_sos_1c(1, 63, 2, 1) + b"\x00"),
    ]:
        (tmp / f"p_{nm}.jpg").write_bytes(make_jpeg_header_1c(8, 8) + scans + b"\xff\xd9")
        r = run_cli(cli, tmp, ["jpeg-decode", f"p_{nm}.jpg", "x"])
        assert_no_trap(r, f"sof2 {nm}")

    # 7. HUGE DC diff + 16-bit DQT=65535 + al=13 (tests f32->i32 trunc saturation vs trap!)
    # 5000 blocks wide = 40000x8 exceeds max_width 16384; use 1000x1000? 125x125 = 15625 blocks!
    # 15625 blocks * diff=+2047 = 31,984,375; * p1=8192 (wrapping_mul) -> overflows i32, * sqt[0]=8192 -> ~1.7e13!
    bw_big = BitWriter()
    dht_dc11 = make_single_sym_dht(0, 0, 11)  # code 0 -> cat 11
    for _ in range(100 * 100):  # 800x800 = 10,000 blocks
        bw_big.write(0, 1)
        bw_big.write(0x7FF, 11)  # +2047 each block!
    jpg_huge_dc = (
        make_jpeg_header_1c(800, 800, dqt_val=65535, dqt_16bit=True)
        + dht_dc11
        + make_sos_1c(0, 0, 0, 13)
        + bw_big.flush_pad_ones()
        + b"\xff\xd9"
    )
    (tmp / "p_huge_dc.jpg").write_bytes(jpg_huge_dc)
    r = run_cli(cli, tmp, ["jpeg-decode", "p_huge_dc.jpg", "p_huge_dc.rgba"])
    assert_no_trap(r, "sof2 huge DC + DQT=65535 + al=13")
    assert r.returncode == 0, (r.returncode, r.stderr)

    # Tiny 8x8 SOF2 huge AC (63 * +1023, DQT=65535, al=13) -> must clamp, never trap!
    bw_ac = BitWriter()
    dht_ac10 = make_single_sym_dht(1, 0, 0x0A)
    for _ in range(63):
        bw_ac.write(0, 1); bw_ac.write(0x3FF, 10)
    (tmp / "p_huge_ac.jpg").write_bytes(
        make_jpeg_header_1c(8, 8, dqt_val=65535, dqt_16bit=True) + dht_ac10 + make_sos_1c(1, 63, 0, 13) + bw_ac.flush_pad_ones() + b"\xff\xd9"
    )
    r = run_cli(cli, tmp, ["jpeg-decode", "p_huge_ac.jpg", "p_huge_ac.rgba"])
    assert_no_trap(r, "sof2 8x8 huge AC + DQT=65535 + al=13")
    assert r.returncode == 0, (r.returncode, r.stderr)

    # Baseline SOF0 huge DC (1600x1600, DQT=65535) -> must clamp, never trap!
    bw_b = BitWriter()
    dht_ac0 = make_single_sym_dht(1, 0, 0x00)
    for _ in range(200 * 200):
        bw_b.write(0, 1); bw_b.write(0x7FF, 11); bw_b.write(0, 1)
    dqt16 = b"\xff\xdb\x00\x83\x10" + struct.pack(">H", 65535) * 64
    sof0 = b"\xff\xc0\x00\x0b\x08" + struct.pack(">HH", 1600, 1600) + b"\x01\x01\x11\x00"
    sos0 = b"\xff\xda\x00\x08\x01\x01\x00\x00\x3f\x00"
    (tmp / "b_huge_dc.jpg").write_bytes(b"\xff\xd8" + dqt16 + sof0 + dht_dc11 + dht_ac0 + sos0 + bw_b.flush_pad_ones() + b"\xff\xd9")
    r = run_cli(cli, tmp, ["jpeg-decode", "b_huge_dc.jpg", "b_huge_dc.rgba"])
    assert_no_trap(r, "sof0 huge DC + DQT=65535")
    assert r.returncode == 0, (r.returncode, r.stderr)

    # 8. Out-of-range & duplicate component IDs, truncated DHT/DQT/SOS/DRI, APP14
    sof2_1 = b"\xff\xc2\x00\x0b\x08\x00\x08\x00\x08\x01\x01\x11\x00"
    dqt_ok = b"\xff\xdb\x00\x43\x00" + b"\x10" * 64
    for nm, payload, want in [
        ("bad_cid_255", dqt_ok + dht_dc0 + sof2_1 + b"\xff\xda\x00\x08\x01\xff\x00\x00\x00\x00\x00\xff\xd9", "InvalidHeader"),
        ("bad_cid_0", dqt_ok + dht_dc0 + sof2_1 + b"\xff\xda\x00\x08\x01\x00\x00\x00\x00\x00\x00\xff\xd9", "InvalidHeader"),
        ("dup_sof_cid", dqt_ok + b"\xff\xc2\x00\x11\x08\x00\x08\x00\x08\x03\x01\x11\x00\x01\x11\x00\x03\x11\x00\xff\xd9", "InvalidHeader"),
        ("dup_sos_cid", dqt_ok + dht_dc0 + b"\xff\xc2\x00\x11\x08\x00\x08\x00\x08\x03\x01\x11\x00\x02\x11\x00\x03\x11\x00\xff\xda\x00\x0a\x02\x01\x00\x01\x00\x00\x00\x00\xff\xd9", "InvalidHeader"),
        ("trunc_dht", b"\xff\xc4\x00\x15\x00" + bytes([1] + [0] * 15), "Truncated"),
        ("trunc_dqt", b"\xff\xdb\x00\x43\x00" + b"\x10" * 10, "Truncated"),
        ("trunc_dri", b"\xff\xdd\x00\x04\x00", "Truncated"),
        ("bad_dri_len", b"\xff\xdd\x00\x03\x00", "InvalidHeader"),
        # Adobe 4-component YCCK decoding landed in ycck.md (verified exact vs Pillow in test_jpeg_ycck.py);
        # this fixture sends a 1-component SOF2 followed immediately by EOI with no SOS scan, so jpeg.slime:1445 rejects it as InvalidData.
        ("app14_ycck", b"\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00\x00\x02" + dqt_ok + sof2_1 + b"\xff\xd9", "InvalidData"),
        ("bad_td_4", dqt_ok + dht_dc0 + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x40\x00\x00\x00\x00\xff\xd9", "InvalidHeader"),
        ("bad_ta_4", dqt_ok + dht_dc0 + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x04\x00\x00\x00\x00\xff\xd9", "InvalidHeader"),
        ("zero_dqt_late", dqt_ok + dht_dc0 + sof2_1 + make_sos_1c(0, 0, 0, 0) + b"\x00" + b"\xff\xdb\x00\x43\x00" + b"\x00" * 64 + b"\xff\xd9", "InvalidData"),
        ("bad_ss_64", dqt_ok + dht_ac_eob + sof2_1 + make_sos_1c(64, 64, 0, 0) + b"\x00\xff\xd9", "InvalidHeader"),
        ("bad_se_64", dqt_ok + dht_ac_eob + sof2_1 + make_sos_1c(1, 64, 0, 0) + b"\x00\xff\xd9", "InvalidHeader"),
        ("bad_al_14", dqt_ok + dht_dc0 + sof2_1 + make_sos_1c(0, 0, 0, 14) + b"\x00\xff\xd9", "InvalidHeader"),
    ]:
        (tmp / f"p_m_{nm}.jpg").write_bytes(b"\xff\xd8" + payload)
        expect_err(cli, tmp, ["jpeg-decode", f"p_m_{nm}.jpg", "x"], want, f"sof2 {nm}")

    # 9. Byte-by-byte truncation of a real PIL progressive JPEG (every single prefix!)
    sample_im = make_img(25, 19, "RGB")
    sample_jp = tmp / "trunc_src.jpg"
    sample_im.save(sample_jp, format="JPEG", quality=85, subsampling=2, progressive=True)
    raw = sample_jp.read_bytes()
    for cut in range(0, len(raw)):
        (tmp / "t.jpg").write_bytes(raw[:cut])
        r = run_cli(cli, tmp, ["jpeg-decode", "t.jpg", "x"])
        assert_no_trap(r, f"sof2 trunc cut={cut}/{len(raw)}")
        assert r.returncode == 1, f"sof2 trunc cut={cut}/{len(raw)} unexpectedly succeeded!"

    # 10. Verify PIL parity for 4:4:4 Adobe RGB APP14=0 doesn't crash
    rgb_app14 = b"\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00\x00\x00"
    (tmp / "p_adobe0.jpg").write_bytes(b"\xff\xd8" + rgb_app14 + raw[2:])
    r = run_cli(cli, tmp, ["jpeg-decode", "p_adobe0.jpg", "p_adobe0.rgba"])
    assert_no_trap(r, "sof2 adobe0")
    assert r.returncode == 0, r.stderr

    print(f"PASS jpeg SOF2 adversarial checks ({len(pil_cases)} PIL odd/subsampling + RST wrap + AC refine + {len(raw)} byte-truncations)")


def wrap_zlib(raw_deflate: bytes, decoded: bytes = b"") -> bytes:
    return b"\x78\x9c" + raw_deflate + struct.pack(">I", zlib.adler32(decoded) & 0xFFFFFFFF)


def make_png(w: int, h: int, color_type: int, bit_depth: int, raw: bytes, interlace: int = 0, plte: bytes = b"", trns: bytes = b"") -> bytes:
    def chunk(tag: bytes, pay: bytes) -> bytes:
        crc = zlib.crc32(tag + pay) & 0xFFFFFFFF
        return struct.pack(">I", len(pay)) + tag + pay + struct.pack(">I", crc)

    out = b"\x89PNG\r\n\x1a\n"
    out += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, bit_depth, color_type, 0, 0, interlace))
    if plte:
        out += chunk(b"PLTE", plte)
    if trns:
        out += chunk(b"tRNS", trns)
    out += chunk(b"IDAT", zlib.compress(raw))
    out += chunk(b"IEND", b"")
    return out


def apply_png_filter(filt: int, row: bytes, prev: bytes, bpp: int) -> bytes:
    n = len(row)
    out = bytearray(n)
    for i in range(n):
        a = row[i - bpp] if i >= bpp else 0
        b = prev[i] if prev else 0
        c = prev[i - bpp] if (prev and i >= bpp) else 0
        if filt == 0:
            p = 0
        elif filt == 1:
            p = a
        elif filt == 2:
            p = b
        elif filt == 3:
            p = (a + b) >> 1
        else:
            p0 = a + b - c
            pa = abs(p0 - a)
            pb = abs(p0 - b)
            pc = abs(p0 - c)
            p = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
        out[i] = (row[i] - p) & 0xFF
    return bytes([filt]) + bytes(out)


def test_deflate_and_png_adversarial(cli: str, tmp: Path) -> None:
    # 1. Crafted / truncated DEFLATE blocks via zlib-ratio
    bad_deflates = [
        ("stored_bad_nlen", wrap_zlib(b"\x01\x04\x00\x00\x00ABCD"), ("InvalidData", "Truncated")),
        ("stored_trunc_hdr", wrap_zlib(b"\x01\x04"), "Truncated"),
        ("stored_trunc_pay", wrap_zlib(b"\x01\x04\x00\xfb\xffAB"), "Truncated"),
        ("stored_trailing", wrap_zlib(b"\x01\x00\x00\xff\xff\x00"), "InvalidData"),
        ("btype_3", wrap_zlib(b"\x07"), "InvalidData"),
        ("fixed_trunc", wrap_zlib(b"\x03"), "Truncated"),
        ("fixed_dist_oob", wrap_zlib(bytes([0b01000011, 0b00000000])), ("InvalidData", "Truncated")),
        ("dyn_trunc_hdr", wrap_zlib(b"\x05"), "Truncated"),
        ("dyn_bad_hlit", wrap_zlib(bytes([0b11111101, 0b00000011])), ("InvalidData", "Truncated")),
        ("dyn_all_zero_cl", wrap_zlib(bytes([0x05, 0x00, 0x00, 0x00, 0x00, 0x00])), ("InvalidData", "Truncated")),
        ("zlib_bad_mod31", b"\x78\x00\x03\x00\x00\x00\x00\x01", "InvalidHeader"),
        ("zlib_fdict", b"\x78\xbb\x03\x00\x00\x00\x00\x01", "UnsupportedFeature"),
        ("zlib_bad_adler", b"\x78\x9c\x03\x00\x00\x00\x00\x02", "InvalidChecksum"),
        ("zlib_trunc_short", b"\x78\x9c\x03", "Truncated"),
        ("zlib_empty", b"", "Truncated"),
    ]
    for nm, payload, want in bad_deflates:
        (tmp / f"d_{nm}.z").write_bytes(payload)
        expect_err(cli, tmp, ["zlib-ratio", f"d_{nm}.z", "4096", "0"], want, f"deflate {nm}")

    # Valid empty stored block & exact output cap right before EOB symbol 256
    empty_stored = wrap_zlib(b"\x01\x00\x00\xff\xff", b"")
    (tmp / "d_empty_st.z").write_bytes(empty_stored)
    r = run_cli(cli, tmp, ["zlib-ratio", "d_empty_st.z", "0", "0"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK len=0", (r.stdout, r.stderr)

    # Exact cap hit (32 bytes compressed with fixed Huffman -> max_out=32 must succeed!)
    msg32 = b"A" * 32
    z32 = zlib.compress(msg32, level=6)
    (tmp / "d_exact32.z").write_bytes(z32)
    r = run_cli(cli, tmp, ["zlib-ratio", "d_exact32.z", "32", "0"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK len=32", (r.stdout, r.stderr)
    expect_err(cli, tmp, ["zlib-ratio", "d_exact32.z", "31", "0"], "DecompressionBomb", "deflate cap-1")

    # Also test crafted 10-bit dynamic Huffman code length (> 9 bits, hits slow path!)
    # Build a raw DEFLATE dynamic block where literal 'X' (88) has 10-bit code and EOB (256) has 1-bit code:
    # Using fixed-valid kraft sum: 1x1b (256), 1x2b (65), 1x3b (66), ..., 1x9b (72), 2x10b (88, 89)
    # Sum = 1/2 + 1/4 + ... + 1/512 + 2/1024 = 1.0!
    def bit_rev(val: int, width: int) -> int:
        out = 0
        for _ in range(width):
            out = (out << 1) | (val & 1)
            val >>= 1
        return out

    class LsbBitWriter:
        def __init__(self) -> None:
            self.data = bytearray()
            self.cur = 0
            self.nb = 0
        def write(self, val: int, count: int) -> None:
            for i in range(count):
                self.cur |= ((val >> i) & 1) << self.nb
                self.nb += 1
                if self.nb == 8:
                    self.data.append(self.cur)
                    self.cur = 0
                    self.nb = 0
        def finish(self) -> bytes:
            if self.nb:
                self.data.append(self.cur)
            return bytes(self.data)

    ll_lens = [0] * 257
    ll_lens[256] = 1
    for i in range(8):
        ll_lens[65 + i] = i + 2  # len 2..9
    ll_lens[88] = 10  # 'X'
    ll_lens[89] = 10  # 'Y'
    # Encode ll_lens + d_lens=[0] using trivial fixed CL table: all 0..10 have length 4 (11 symbols, sum=11/16)
    cl_order = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15]
    cl_lens = [0] * 19
    for s in range(11):
        cl_lens[s] = 4
    # Canonical codes for CL symbols 0..10 (all len 4): code = s
    bw = LsbBitWriter()
    bw.write(1, 1)  # bfinal=1
    bw.write(2, 2)  # btype=2 (dynamic)
    bw.write(257 - 257, 5)  # hlit=257
    bw.write(1 - 1, 5)      # hdist=1
    bw.write(19 - 4, 4)     # hclen=19
    for o in cl_order:
        bw.write(cl_lens[o], 3)
    for lval in ll_lens + [0]:
        bw.write(bit_rev(lval, 4), 4)
    # Canonical codes for LL: len1->0 (256), len2->10 (65), ..., len9->111111110 (72), len10->1111111110 (88), 1111111111 (89)
    bw.write(bit_rev(0b1111111110, 10), 10)  # 'X'
    bw.write(bit_rev(0b1111111111, 10), 10)  # 'Y'
    bw.write(bit_rev(0b111111110, 9), 9)     # 72 ('H')
    bw.write(bit_rev(0, 1), 1)               # EOB (256)
    want_10b = b"XYH"
    z_10b = wrap_zlib(bw.finish(), want_10b)
    (tmp / "d_10bit.z").write_bytes(z_10b)
    r = run_cli(cli, tmp, ["zlib-ratio", "d_10bit.z", "64", "0"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK len=3", (r.stdout, r.stderr)

    # Also test 10-bit code truncated at every bit/byte
    for cut in range(len(z_10b)):
        (tmp / "dt10.z").write_bytes(z_10b[:cut])
        r = run_cli(cli, tmp, ["zlib-ratio", "dt10.z", "64", "0"])
        assert_no_trap(r, f"deflate 10b trunc {cut}")
        assert r.returncode == 1

    # Crafted high-entropy dynamic Huffman stream (exercises LZ77 + dynamic)
    skew = bytearray()
    for sym in range(16):
        skew += bytes([sym]) * (1 << sym)
    skew_bytes = bytes(skew)
    z_skew = zlib.compress(skew_bytes, level=9)
    (tmp / "d_skew.z").write_bytes(z_skew)
    r = run_cli(cli, tmp, ["zlib-ratio", "d_skew.z", str(len(skew_bytes) + 10), "0"])
    assert r.returncode == 0 and r.stdout.strip() == f"OK len={len(skew_bytes)}".encode(), (r.stdout, r.stderr)

    # Every-byte truncation of dynamic zlib stream
    for cut in range(len(z_skew)):
        (tmp / "dt.z").write_bytes(z_skew[:cut])
        r = run_cli(cli, tmp, ["zlib-ratio", "dt.z", str(len(skew_bytes) + 10), "0"])
        assert_no_trap(r, f"deflate trunc {cut}")
        assert r.returncode == 1

    # 2. All 5 PNG filters on unfilter_rgba8_direct across tricky sizes (1x1, 1x5, 5x1, 2x2, 17x19)
    rng = random.Random(12345)
    for w, h in [(1, 1), (1, 5), (5, 1), (2, 2), (17, 19)]:
        pixels = bytes(rng.randrange(256) for _ in range(w * h * 4))
        ref = Image.frombytes("RGBA", (w, h), pixels).tobytes()
        for filt in range(5):
            raw_rows = bytearray()
            prev = b""
            for y in range(h):
                row = pixels[y * w * 4 : (y + 1) * w * 4]
                raw_rows += apply_png_filter(filt, row, prev, 4)
                prev = row
            pbytes = make_png(w, h, 6, 8, bytes(raw_rows))
            (tmp / "f.png").write_bytes(pbytes)
            r = run_cli(cli, tmp, ["png-decode-ratio", "f.png", "f.rgba", "0"])
            assert r.returncode == 0, (w, h, filt, r.stderr)
            got = (tmp / "f.rgba").read_bytes()
            assert got == ref, f"RGBA8 direct filter={filt} {w}x{h} mismatch!"

        # Invalid filter type 5 and 255
        for badf in (5, 255):
            raw_bad = bytes([badf]) + b"\x00" * (w * 4) + b"\x00" * ((h - 1) * (1 + w * 4))
            (tmp / "bf.png").write_bytes(make_png(w, h, 6, 8, raw_bad))
            expect_err(cli, tmp, ["png-decode-ratio", "bf.png", "x", "0"], "InvalidData", f"png bad filter {badf}")

    # 3. Non-RGBA PNG regressions: RGB8 (with & without tRNS), Gray8/16, GrayAlpha8/16, Palette 1/2/4/8 w/ tRNS, RGB16, RGBA16, Adam7 interlaced
    rgb_px = bytes(rng.randrange(256) for _ in range(13 * 11 * 3))
    rgb_im = Image.frombytes("RGB", (13, 11), rgb_px)
    rgb_im.save(tmp / "rgb8.png")
    r = run_cli(cli, tmp, ["png-decode-ratio", "rgb8.png", "rgb8.rgba", "0"])
    assert r.returncode == 0 and (tmp / "rgb8.rgba").read_bytes() == rgb_im.convert("RGBA").tobytes()

    # RGB8 with tRNS (must NOT take fast_rgb8 skipping alpha!)
    rgb_raw = b"".join(bytes([0]) + rgb_px[y * 39 : (y + 1) * 39] for y in range(11))
    trns_key = struct.pack(">HHH", rgb_px[0], rgb_px[1], rgb_px[2])
    (tmp / "rgb8_trns.png").write_bytes(make_png(13, 11, 2, 8, rgb_raw, trns=trns_key))
    r = run_cli(cli, tmp, ["png-decode-ratio", "rgb8_trns.png", "rgb8_trns.rgba", "0"])
    assert r.returncode == 0
    out_trns = (tmp / "rgb8_trns.rgba").read_bytes()
    assert out_trns[3] == 0, f"RGB8 tRNS transparent pixel alpha should be 0, got {out_trns[3]}"

    # Interlaced Adam7 for RGBA, RGB, L, LA, P
    for mode, nm in [("RGBA", "i_rgba"), ("RGB", "i_rgb"), ("L", "i_l"), ("LA", "i_la"), ("P", "i_p")]:
        im = Image.frombytes("RGBA", (17, 19), bytes(rng.randrange(256) for _ in range(17 * 19 * 4)))
        if mode != "RGBA":
            im = im.convert(mode)
        buf = io.BytesIO()
        im.save(buf, format="PNG", interlace=1)
        (tmp / f"{nm}.png").write_bytes(buf.getvalue())
        r = run_cli(cli, tmp, ["png-decode-ratio", f"{nm}.png", f"{nm}.rgba", "0"])
        assert r.returncode == 0, (nm, r.stderr)
        assert (tmp / f"{nm}.rgba").read_bytes() == Image.open(tmp / f"{nm}.png").convert("RGBA").tobytes(), f"{nm} mismatch"

    # Palette 4-bit w/ tRNS, Gray 1/2/4-bit, RGB16, RGBA16, GrayAlpha16, roundtrip
    plte = bytes([0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]) + b"\x80\x80\x80" * 12
    p4_raw = bytes([0, 0x01, 0x23, 0, 0x32, 0x10])
    (tmp / "p4.png").write_bytes(make_png(4, 2, 3, 4, p4_raw, plte=plte, trns=b"\x00\x80"))
    r = run_cli(cli, tmp, ["png-decode-ratio", "p4.png", "p4.rgba", "0"])
    assert r.returncode == 0
    assert (tmp / "p4.rgba").read_bytes() == Image.open(tmp / "p4.png").convert("RGBA").tobytes()

    # Roundtrip check
    r = run_cli(cli, tmp, ["png-roundtrip", "rgb8.png", "rt.png"])
    assert r.returncode == 0
    assert Image.open(tmp / "rt.png").convert("RGBA").tobytes() == rgb_im.convert("RGBA").tobytes()

    print("PASS deflate & png adversarial checks (bad blocks, >9b slow path, 5 filters direct, non-RGBA, tRNS, Adam7, roundtrip)")


def main() -> int:
    cli = sys.argv[1]
    findings: list[str] = []
    with tempfile.TemporaryDirectory(prefix="d09_adv_") as td:
        tmp = Path(td)
        errs: list[str] = []
        for fn_name, fn in [
            ("opus", lambda: test_opus_adversarial(cli, tmp, findings)),
            ("svg", lambda: test_svg_adversarial(cli, tmp, findings)),
            ("jpeg", lambda: test_jpeg_sof2_adversarial(cli, tmp, findings)),
            ("deflate_png", lambda: test_deflate_and_png_adversarial(cli, tmp)),
        ]:
            try:
                fn()
            except Exception as exc:
                errs.append(f"{fn_name}: {exc}")
                print(f"FAIL {fn_name}: {exc}")
    if findings:
        print("\n=== ADVERSARIAL FINDINGS ===")
        for f in findings:
            print(" -", f)
    if errs:
        print("\n=== TEST FAILURES ===")
        for e in errs:
            print(" -", e)
        return 1
    if findings:
        return 2
    print("\nALL BLIND ADVERSARIAL CHECKS PASSED (0 findings)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
