#!/usr/bin/env python3
"""Targeted regression suite for D09 provisional closure:
1. Ogg/Opus interleaved logical stream serial filtering (pending_pkt isolation)
2. SVG rect rx/ry, safe style="..." + XSS/scheme/url() hardening, arcs A/a, skewX/skewY
3. Progressive JPEG (SOF2) spectral selection + successive approximation + malformed scans
"""

from __future__ import annotations

import math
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


def ogg_crc(data: bytes) -> int:
    c = 0
    for b in data:
        c ^= b << 24
        for _ in range(8):
            c = ((c << 1) ^ 0x04C11DB7) & 0xFFFFFFFF if (c & 0x80000000) else (c << 1) & 0xFFFFFFFF
    return c


def make_ogg_page(pay: bytes, segs: list[int], serial: int, seq: int, granule: int = 0, hdr_type: int = 0) -> bytes:
    hdr = bytearray(b"OggS\x00" + bytes([hdr_type]) + struct.pack("<QIII", granule, serial, seq, 0) + bytes([len(segs)]) + bytes(segs))
    c = ogg_crc(bytes(hdr) + pay)
    hdr[22:26] = struct.pack("<I", c)
    return bytes(hdr) + pay


def px_at(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    o = (y * w + x) * 4
    return (buf[o], buf[o + 1], buf[o + 2], buf[o + 3])


def test_opus_interleaved(cli: str, tmp: Path) -> None:
    head = b"OpusHead" + bytes([1, 2, 0, 0]) + struct.pack("<I", 48000) + b"\x00\x00\x00"
    tags = b"OpusTags" + b"\x00" * 8
    # Valid single-frame Opus packet (config=0, stereo=0, code=0) split across two pages
    opus_p0 = bytes([0x00]) + b"\xaa" * 254
    opus_p1 = b"\xbb" * 20

    # Unrelated logical stream serial=200 with a fake payload & non-zero granule
    other_bos = make_ogg_page(b"\x01vorbis\x00\x00\x00\x00", [11], serial=200, seq=0, granule=999, hdr_type=0x02)
    other_mid = make_ogg_page(b"GARBAGE_STREAM", [14], serial=200, seq=1, granule=123456)
    other_unterm = make_ogg_page(b"\x55" * 255, [255], serial=200, seq=2, granule=777)

    # Op stream serial=100
    s1_head = make_ogg_page(head, [len(head)], serial=100, seq=0, hdr_type=0x02)
    s1_tags = make_ogg_page(tags, [len(tags)], serial=100, seq=1)
    s1_aud0 = make_ogg_page(opus_p0, [255], serial=100, seq=2, granule=480)
    s1_aud1 = make_ogg_page(opus_p1, [len(opus_p1)], serial=100, seq=3, granule=960, hdr_type=0x05)

    # 1. Interleaved before OpusHead, between head/tags, and mid-packet (must ignore serial=200)
    (tmp / "interleaved.opus").write_bytes(other_bos + s1_head + other_mid + s1_tags + s1_aud0 + other_mid + s1_aud1)
    r = run_cli(cli, tmp, ["opus-probe", "interleaved.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=4 pkts=3", (r.stdout, r.stderr)

    # 2. Unterminated serial=100 followed by terminated serial=200 must still report Truncated
    (tmp / "unterm_s1.opus").write_bytes(s1_head + s1_tags + s1_aud0 + other_mid)
    expect_err(cli, tmp, ["opus-probe", "unterm_s1.opus"], "Truncated", "opus unterm s1 with s2")

    # 3. Valid serial=100 followed by unterminated serial=200 must succeed
    (tmp / "unterm_s2.opus").write_bytes(s1_head + s1_tags + s1_aud0 + s1_aud1 + other_unterm)
    r = run_cli(cli, tmp, ["opus-probe", "unterm_s2.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=4 pkts=3", (r.stdout, r.stderr)

    # 4. Corrupt CRC on interleaved serial=200 page must still fail InvalidChecksum
    bad_other = bytearray(other_mid)
    bad_other[-1] ^= 0x01
    (tmp / "badcrc_s2.opus").write_bytes(s1_head + bytes(bad_other) + s1_tags + s1_aud0 + s1_aud1)
    expect_err(cli, tmp, ["opus-probe", "badcrc_s2.opus"], "InvalidChecksum", "opus interleaved bad crc")

    # 5. Continuation page from serial=200 starting with "OpusHead" must not falsely latch
    fake_cont = make_ogg_page(head, [len(head)], serial=200, seq=1, hdr_type=0x01)
    (tmp / "fakecont.opus").write_bytes(fake_cont + s1_head + s1_tags + s1_aud0 + s1_aud1)
    r = run_cli(cli, tmp, ["opus-probe", "fakecont.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=4 pkts=3", (r.stdout, r.stderr)

    # 6. Non-BOS page (hdr_type=0x00) starting with "OpusHead" must not hijack BOS OpusHead
    fake_head = b"OpusHead" + bytes([1, 1, 0, 0]) + struct.pack("<I", 24000) + b"\x00\x00\x00"
    fake_non_bos = make_ogg_page(fake_head, [len(fake_head)], serial=200, seq=0, hdr_type=0x00)
    (tmp / "fakenonbos.opus").write_bytes(fake_non_bos + s1_head + s1_tags + s1_aud0 + s1_aud1)
    r = run_cli(cli, tmp, ["opus-probe", "fakenonbos.opus"])
    assert r.returncode == 0 and r.stdout.strip() == b"OK ch=2 sr=48000 pages=4 pkts=3", (r.stdout, r.stderr)

    print("PASS opus interleaved serial filtering (6/6)")


def test_svg_closure(cli: str, tmp: Path) -> None:
    # 1. Rounded rect rx/ry + rx-only mirroring + clamping + stroke
    (tmp / "rrect.svg").write_text(
        '<svg width="64" height="64">'
        '<rect width="64" height="64" fill="white"/>'
        '<rect x="4" y="4" width="40" height="40" rx="12" fill="red"/>'
        '<rect x="4" y="48" width="12" height="12" rx="99" fill="blue"/>'
        '</svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "rrect.svg", "rrect.rgba"])
    assert r.returncode == 0, r.stderr
    px = (tmp / "rrect.rgba").read_bytes()
    assert px_at(px, 64, 4, 4) == (255, 255, 255, 255), f"top-left rounded corner should stay white: {px_at(px, 64, 4, 4)}"
    assert px_at(px, 64, 43, 4) == (255, 255, 255, 255), "top-right rounded corner should stay white"
    assert px_at(px, 64, 4, 43) == (255, 255, 255, 255), "bottom-left rounded corner should stay white"
    assert px_at(px, 64, 43, 43) == (255, 255, 255, 255), "bottom-right rounded corner should stay white"
    assert px_at(px, 64, 24, 24) == (255, 0, 0, 255), "rounded rect center should be red"
    assert px_at(px, 64, 24, 5) == (255, 0, 0, 255), "rounded rect top midpoint should be red"
    assert px_at(px, 64, 4, 48) == (255, 255, 255, 255), "clamped blue rect corner should stay white"
    assert px_at(px, 64, 10, 54) == (0, 0, 255, 255), "clamped blue rect center should be blue"

    # 2. Safe inline style="..." overrides presentation attributes
    (tmp / "style.svg").write_text(
        '<svg width="40" height="40">'
        '<rect width="40" height="40" fill="white"/>'
        '<rect x="4" y="4" width="20" height="20" fill="blue" '
        'style="font-family: sans-serif; fill: rgb(255, 0, 0); stroke: #00ff00; stroke-width: 4px; fill-opacity: 1"/>'
        '<path d="M 2 24 H 38 V 38 H 2 Z M 12 28 H 28 V 34 H 12 Z" '
        'style="fill: #0000ff; fill-rule: evenodd"/>'
        '</svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "style.svg", "style.rgba"])
    assert r.returncode == 0, r.stderr
    px = (tmp / "style.rgba").read_bytes()
    assert px_at(px, 40, 14, 14) == (255, 0, 0, 255), px_at(px, 40, 14, 14)
    assert px_at(px, 40, 4, 14) == (0, 255, 0, 255), px_at(px, 40, 4, 14)
    assert px_at(px, 40, 6, 31) == (0, 0, 255, 255), px_at(px, 40, 6, 31)
    assert px_at(px, 40, 20, 31) == (255, 255, 255, 255), px_at(px, 40, 20, 31)

    # 3. style="..." XSS / scheme / url() / comment / escape hardening
    bad_styles = [
        ("url_frag", 'fill: url(#grad)'),
        ("url_ext", 'fill: url(https://evil.example/x.svg)'),
        ("url_ws", 'background: U R L ( http://evil.example/x )'),
        ("expr", 'fill: expression(alert(1))'),
        ("js", 'fill: javascript:alert(1)'),
        ("data", 'fill: data:image/svg+xml,foo'),
        ("comment", 'fill: red; /* obfuscate */'),
        ("escape", 'fill: \\75 rl(http://evil)'),
        ("import", "@import 'evil.css'"),
        ("behavior", 'behavior: url(#default#VML)'),
        ("entity_url", 'fill: &#x75;rl(http://evil)'),
        ("slash_slash", 'fill: //evil.example/x'),
    ]
    for nm, st in bad_styles:
        (tmp / f"bad_st_{nm}.svg").write_text(f'<svg width="10" height="10"><rect width="10" height="10" style="{st}"/></svg>')
        expect_err(cli, tmp, ["svg-render", f"bad_st_{nm}.svg", "x"], "SecurityViolation", f"svg style {nm}")

    # Duplicate normalized style attrs must not shadow an unsafe style
    for nm, attrs in [
        ("dup_ns", 'svg:style="fill: url(http://evil)" style="fill: red"'),
        ("dup_case", 'STYLE="fill: url(http://evil)" style="fill: red"'),
    ]:
        (tmp / f"bad_st_{nm}.svg").write_text(f'<svg width="10" height="10"><rect width="10" height="10" {attrs}/></svg>')
        expect_err(cli, tmp, ["svg-render", f"bad_st_{nm}.svg", "x"], "SecurityViolation", f"svg style {nm}")

    # 4. SVG arcs A/a (semicircle, sweep direction, compact 01 flags, zero-radius fallback, huge radius)
    (tmp / "arc.svg").write_text(
        '<svg width="64" height="64">'
        '<rect width="64" height="64" fill="white"/>'
        '<path d="M 16 32 A 16 16 0 0 1 48 32 Z" fill="red"/>'
        '<path d="M 16 32 a16 16 0 0032 0 Z" fill="blue"/>'
        '<path d="M 4 56 A 0 0 0 0 1 60 56" fill="none" stroke="green" stroke-width="4"/>'
        '<path d="M 2 2 A 1e30 1e30 0 1 1 6 6" fill="none" stroke="black" stroke-width="2"/>'
        '</svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "arc.svg", "arc.rgba"])
    assert r.returncode == 0, r.stderr
    px = (tmp / "arc.rgba").read_bytes()
    assert px_at(px, 64, 32, 22) == (255, 0, 0, 255), f"upper semicircle should be red: {px_at(px, 64, 32, 22)}"
    assert px_at(px, 64, 32, 42) == (0, 0, 255, 255), f"lower semicircle (compact a..00) should be blue: {px_at(px, 64, 32, 42)}"
    assert px_at(px, 64, 32, 10) == (255, 255, 255, 255), "outside arc should be white"
    assert px_at(px, 64, 32, 56) == (0, 128, 0, 255), f"zero-radius arc line fallback missing: {px_at(px, 64, 32, 56)}"

    # 5. skewX / skewY transforms + singular 90 deg rejection
    (tmp / "skew.svg").write_text(
        '<svg width="64" height="64">'
        '<rect width="64" height="64" fill="white"/>'
        '<rect x="0" y="0" width="16" height="16" fill="red" transform="translate(8,4) skewX(45)"/>'
        '<rect x="0" y="0" width="16" height="16" fill="blue" transform="translate(8,32) skewY(45)"/>'
        '</svg>'
    )
    r = run_cli(cli, tmp, ["svg-render", "skew.svg", "skew.rgba"])
    assert r.returncode == 0, r.stderr
    px = (tmp / "skew.rgba").read_bytes()
    # skewX(45): y=0 stays at x in [8,24); y=12 shifts by +12 -> x in [20,36)
    assert px_at(px, 64, 12, 5) == (255, 0, 0, 255), px_at(px, 64, 12, 5)
    assert px_at(px, 64, 28, 16) == (255, 0, 0, 255), px_at(px, 64, 28, 16)
    assert px_at(px, 64, 10, 16) == (255, 255, 255, 255), px_at(px, 64, 10, 16)
    # skewY(45): x=0 stays at y in [32,48); x=12 shifts by +12 -> y in [44,60)
    assert px_at(px, 64, 9, 36) == (0, 0, 255, 255), px_at(px, 64, 9, 36)
    assert px_at(px, 64, 20, 52) == (0, 0, 255, 255), px_at(px, 64, 20, 52)
    assert px_at(px, 64, 20, 34) == (255, 255, 255, 255), px_at(px, 64, 20, 34)

    for nm, tf in [("x90", "skewX(90)"), ("y90", "skewY(90)"), ("x2e38", "skewX(2e38)"), ("y2e38", "skewY(2e38)")]:
        (tmp / f"skew_{nm}.svg").write_text(f'<svg width="10" height="10"><rect width="4" height="4" transform="{tf}"/></svg>')
        expect_err(cli, tmp, ["svg-render", f"skew_{nm}.svg", "x"], "InvalidData", f"svg singular/nan {tf}")

    print("PASS svg closure (rect rx/ry, style + 12 XSS blocks, arcs A/a, skewX/skewY + singular guard)")


def test_progressive_jpeg(cli: str, tmp: Path) -> None:
    def make_smooth(w: int, h: int) -> Image.Image:
        im = Image.new("RGB", (w, h))
        for y in range(h):
            for x in range(w):
                im.putpixel((x, y), ((x * 4) % 256, (y * 5) % 256, ((x + y) * 3) % 256))
        return im

    def make_sharp(w: int, h: int) -> Image.Image:
        im = Image.new("RGB", (w, h))
        for y in range(h):
            for x in range(w):
                im.putpixel((x, y), ((x * 5 + y) % 256, (y * 7 + (x ^ y)) % 256, ((x * 3 + y * 11) % 256)))
        return im

    cases = [
        ("p444", make_sharp(64, 48), 0, 92, 0.5),
        ("p422_smooth", make_smooth(64, 48), 1, 90, 2.0),
        ("p420_smooth", make_smooth(64, 48), 2, 88, 2.0),
        ("p422_sharp", make_sharp(64, 48), 1, 90, 3.0),
        ("p420_sharp", make_sharp(64, 48), 2, 88, 5.5),
        ("p_odd_420", make_smooth(37, 29), 2, 90, 2.0),
        ("p_odd_422", make_smooth(63, 47), 1, 85, 2.0),
        ("p_gray_odd", make_sharp(37, 29).convert("L"), None, 90, 1.0),
        ("p_1x1", Image.new("RGB", (1, 1), (200, 100, 50)), 2, 95, 1.0),
        ("p_512", make_sharp(512, 512), 2, 90, 6.5),
        ("p_512_smooth", make_smooth(512, 512), 2, 90, 3.5),
        ("p_512_444", make_sharp(512, 512), 0, 90, 0.2),
    ]
    for name, im, subs, q, max_pil_mae in cases:
        jb = tmp / f"{name}_base.jpg"
        jp = tmp / f"{name}.jpg"
        kw_b = {"format": "JPEG", "quality": q}
        kw_p = {"format": "JPEG", "quality": q, "progressive": True}
        if subs is not None:
            kw_b["subsampling"] = subs
            kw_p["subsampling"] = subs
        im.save(jb, **kw_b)
        im.save(jp, **kw_p)
        ob = tmp / f"{name}_base.rgba"
        op = tmp / f"{name}.rgba"
        rb = run_cli(cli, tmp, ["jpeg-decode", jb.name, ob.name])
        rp = run_cli(cli, tmp, ["jpeg-decode", jp.name, op.name])
        assert rb.returncode == 0 and rp.returncode == 0, (name, rb.returncode, rp.returncode, rp.stderr)
        got_b = ob.read_bytes()
        got_p = op.read_bytes()
        ref = Image.open(jp).convert("RGBA").tobytes()
        assert len(got_p) == len(ref) == len(got_b), (name, len(got_p), len(ref), len(got_b))
        mae_vs_base = sum(abs(a - b) for a, b in zip(got_p, got_b)) / len(got_p)
        mae_vs_pil = sum(abs(a - b) for a, b in zip(got_p, ref)) / len(got_p)
        rmse_vs_pil = math.sqrt(sum((a - b) * (a - b) for a, b in zip(got_p, ref)) / len(got_p))
        assert mae_vs_base < 0.05, f"{name}: prog vs base MAE={mae_vs_base:.4f}"
        assert mae_vs_pil < max_pil_mae, f"{name}: MAE vs PIL={mae_vs_pil:.3f} (limit {max_pil_mae})"
        print(f"  OK progressive {name}: prog_vs_base_MAE={mae_vs_base:.4f} vs_PIL_MAE={mae_vs_pil:.3f} RMSE={rmse_vs_pil:.3f}")

    # Verify malformed progressive scans reject cleanly (zero traps)
    dqt = b"\xff\xdb\x00\x43\x00" + b"\x10" * 64
    dht_dc = b"\xff\xc4\x00\x14\x00" + bytes([1] + [0] * 15) + b"\x00"
    dht_ac = b"\xff\xc4\x00\x14\x10" + bytes([1] + [0] * 15) + b"\x00"
    sof2_1 = b"\xff\xc2\x00\x0b\x08\x00\x08\x00\x08\x01\x01\x11\x00"
    sof2_3 = b"\xff\xc2\x00\x11\x08\x00\x08\x00\x08\x03\x01\x11\x00\x02\x11\x00\x03\x11\x00"
    bad_jpegs = [
        ("zero_scans", dqt + dht_dc + sof2_1 + b"\xff\xd9", "InvalidData"),
        ("ss_gt_se", dqt + dht_ac + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x05\x03\x00\xff\xd9", "InvalidHeader"),
        ("dc_with_ac", dqt + dht_dc + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x00\x3f\x00\xff\xd9", "InvalidHeader"),
        ("interleaved_ac", dqt + dht_ac + sof2_3 + b"\xff\xda\x00\x0c\x03\x01\x00\x02\x00\x03\x00\x01\x3f\x00\xff\xd9", "InvalidHeader"),
        ("bad_ah_al", dqt + dht_dc + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x00\x00\x31\xff\xd9", "InvalidHeader"),
        ("ah_gt_13", dqt + dht_dc + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x00\x00\xed\xff\xd9", "InvalidHeader"),
        ("missing_dht", dqt + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x00\x00\x00\x00\xff\xd9", "InvalidHeader"),
        ("no_eoi", dqt + dht_dc + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x00\x00\x00\x00", "Truncated"),
        ("refine_bad_s", dqt + dht_ac + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x01\x05\x10\x00\xff\xd9", "InvalidData"),
    ]
    # Note: for refine_bad_s, put a DHT AC table whose sole symbol is 0x02 (r=0, s=2) -> InvalidData!
    dht_ac_s2 = b"\xff\xc4\x00\x14\x10" + bytes([1] + [0] * 15) + b"\x02"
    bad_jpegs[-1] = ("refine_bad_s", dqt + dht_ac_s2 + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x01\x05\x10\x00\xff\xd9", "InvalidData")

    for nm, payload, want in bad_jpegs:
        (tmp / f"badp_{nm}.jpg").write_bytes(b"\xff\xd8" + payload)
        expect_err(cli, tmp, ["jpeg-decode", f"badp_{nm}.jpg", "x"], want, f"prog jpeg {nm}")

    # Truncating progressive JPEG right on intermediate SOS marker boundaries (no EOI) must return Truncated
    im_cut = make_smooth(25, 19)
    full_p = tmp / "cut_full.jpg"
    im_cut.save(full_p, format="JPEG", quality=90, progressive=True)
    full_b = full_p.read_bytes()
    cuts = []
    idx = 2
    while idx + 1 < len(full_b):
        if full_b[idx] == 0xFF and full_b[idx + 1] == 0xDA:
            if idx > 10:
                cuts.append(idx)
            idx += 2
            continue
        idx += 1
    assert len(cuts) >= 2, f"expected multiple SOS markers, got {cuts}"
    for ci, cpos in enumerate(cuts):
        fn = f"cut_{cpos}.jpg"
        (tmp / fn).write_bytes(full_b[:cpos])
        want_err = "InvalidHeader" if ci == 0 else "Truncated"
        expect_err(cli, tmp, ["jpeg-decode", fn, "x"], want_err, f"prog jpeg cut@{cpos}")

    # Extreme 16-bit DQT + al=13 progressive DC/AC must clamp cleanly (zero rc=101 IntegerOverflow trap)
    dqt16_max = b"\xff\xdb\x00\x83\x10" + b"\xff\xff" * 64
    dht_dc_11 = b"\xff\xc4\x00\x14\x00" + bytes([1] + [0] * 15) + bytes([11])
    dht_ac_10 = b"\xff\xc4\x00\x14\x10" + bytes([1] + [0] * 15) + bytes([10])
    # 1-bit huff '0' -> cat 11, then 11 ones (+2047) packed into bytes
    dc_scan_bits = b"\x7f\xf8"
    (tmp / "ovf_dc_prog.jpg").write_bytes(
        b"\xff\xd8" + dqt16_max + dht_dc_11 + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x00\x00\x0d" + dc_scan_bits + b"\xff\xd9"
    )
    r = run_cli(cli, tmp, ["jpeg-decode", "ovf_dc_prog.jpg", "ovf_dc.rgba"])
    assert r.returncode == 0, (r.returncode, r.stderr)
    # 63x AC coeff s=10 (+1023), al=13
    bits = []
    for _ in range(63):
        bits.extend([0] + [1] * 10)
    while len(bits) % 8 != 0:
        bits.append(1)
    ac_data = bytearray()
    for i in range(0, len(bits), 8):
        v = 0
        for b in bits[i : i + 8]:
            v = (v << 1) | b
        ac_data.append(v)
        if v == 0xFF:
            ac_data.append(0x00)
    (tmp / "ovf_ac_prog.jpg").write_bytes(
        b"\xff\xd8" + dqt16_max + dht_ac_10 + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x01\x3f\x0d" + bytes(ac_data) + b"\xff\xd9"
    )
    r = run_cli(cli, tmp, ["jpeg-decode", "ovf_ac_prog.jpg", "ovf_ac.rgba"])
    assert r.returncode == 0, (r.returncode, r.stderr)

    # AC refinement ZRL (0xF0) overflowing ss=60..se=63 must reject InvalidData
    dht_ac_zrl = b"\xff\xc4\x00\x14\x10" + bytes([1] + [0] * 15) + b"\xf0"
    (tmp / "refine_zrl_ovf.jpg").write_bytes(
        b"\xff\xd8" + dqt + dht_ac_zrl + sof2_1 + b"\xff\xda\x00\x08\x01\x01\x00\x3c\x3f\x10\x00\xff\xd9"
    )
    expect_err(cli, tmp, ["jpeg-decode", "refine_zrl_ovf.jpg", "x"], "InvalidData", "prog jpeg refine zrl ovf")

    # Baseline 16-bit DQT=65535 DC=+2047 must also clamp cleanly (zero rc=101 trap)
    sof0_1 = b"\xff\xc0\x00\x0b\x08\x00\x08\x00\x08\x01\x01\x11\x00"
    dht_ac_eob = b"\xff\xc4\x00\x14\x10" + bytes([1] + [0] * 15) + b"\x00"
    (tmp / "ovf_dc_base.jpg").write_bytes(
        b"\xff\xd8" + dqt16_max + dht_dc_11 + dht_ac_eob + sof0_1 + b"\xff\xda\x00\x08\x01\x01\x00\x00\x3f\x00\x7f\xf0\xff\xd9"
    )
    r = run_cli(cli, tmp, ["jpeg-decode", "ovf_dc_base.jpg", "ovf_base.rgba"])
    assert r.returncode == 0, (r.returncode, r.stderr)

    print(f"PASS progressive jpeg ({len(cases)} PIL diff + {len(bad_jpegs)} malformed + {len(cuts)} EOI cuts + 3 f32 clamp + ZRL ovf)")


def main() -> int:
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory(prefix="d09_c1_") as td:
        tmp = Path(td)
        test_opus_interleaved(cli, tmp)
        test_svg_closure(cli, tmp)
        test_progressive_jpeg(cli, tmp)
    print("ALL D09 CLOSURE REGRESSION TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
