#!/usr/bin/env python3
"""Independent adversarial review tests for helium-d09-complete (14a6ffe2)."""

from __future__ import annotations

import io
import os
import random
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

from PIL import Image


def run_cli(cli: str, cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run(
        [cli, *args],
        cwd=cwd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def ogg_crc32(data: bytes) -> int:
    crc = 0
    for b in data:
        crc ^= b << 24
        for _ in range(8):
            if crc & 0x80000000:
                crc = ((crc << 1) ^ 0x04C11DB7) & 0xFFFFFFFF
            else:
                crc = (crc << 1) & 0xFFFFFFFF
    return crc


def make_ogg_page(
    packets: list[bytes],
    serial: int,
    seq: int,
    granule: int = 0,
    hdr_type: int = 0,
) -> bytes:
    segs = bytearray()
    body = bytearray()
    for pkt in packets:
        rem = len(pkt)
        while rem >= 255:
            segs.append(255)
            rem -= 255
        segs.append(rem)
        body.extend(pkt)
    hdr = struct.pack(
        "<4sBBQIIIB",
        b"OggS",
        0,
        hdr_type,
        granule,
        serial,
        seq,
        0,
        len(segs),
    )
    page = bytearray(hdr + bytes(segs) + bytes(body))
    crc = ogg_crc32(bytes(page))
    struct.pack_into("<I", page, 22, crc)
    return bytes(page)


def png_chunk(tag: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(tag + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)


def paeth_ref(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def make_paeth_rgba_png(w: int, h: int, pixels: bytes) -> bytes:
    stride = w * 4
    raw = bytearray()
    for y in range(h):
        raw.append(4)  # Paeth filter on every row
        row_start = y * stride
        prev_start = (y - 1) * stride
        for x in range(stride):
            cur = pixels[row_start + x]
            a = pixels[row_start + x - 4] if x >= 4 else 0
            b = pixels[prev_start + x] if y > 0 else 0
            c = pixels[prev_start + x - 4] if (y > 0 and x >= 4) else 0
            raw.append((cur - paeth_ref(a, b, c)) & 0xFF)
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=6)
    return b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", ihdr) + png_chunk(b"IDAT", idat) + png_chunk(b"IEND", b"")


def test_png_paeth_all_ties(cli: str, tmp: Path) -> None:
    rng = random.Random(20270101)
    # Include tie-heavy boundary values (0, 127, 128, 255) and odd widths.
    palette = [0, 1, 127, 128, 254, 255]
    for w, h in [(1, 3), (5, 7), (33, 17), (64, 32)]:
        px = bytearray()
        for y in range(h):
            for x in range(w):
                if y < 2 or x < 2:
                    px.extend([rng.choice(palette) for _ in range(4)])
                elif (x + y) % 5 == 0:
                    # Force exact a==b, b==c, or a==c ties
                    v = rng.choice(palette)
                    px.extend([v, 255 - v, 128, 255 if x % 2 == 0 else 0])
                else:
                    px.extend([rng.randrange(256) for _ in range(4)])
        png_path = tmp / f"paeth_{w}x{h}.png"
        out_path = tmp / f"paeth_{w}x{h}.rgba"
        png_path.write_bytes(make_paeth_rgba_png(w, h, bytes(px)))
        res = run_cli(cli, tmp, ["png-decode", png_path.name, out_path.name])
        assert res.returncode == 0, f"png paeth {w}x{h} failed: {res.stdout!r} {res.stderr!r}"
        got = out_path.read_bytes()
        ref = Image.open(png_path).convert("RGBA").tobytes()
        assert got == bytes(px) == ref, f"png paeth {w}x{h} mismatch vs PIL"
    print("PASS png_paeth_all_ties (4 odd/tie-heavy RGBA8 PNGs byte-exact vs PIL)")


def test_jpeg_4byte_refill_and_truncation(cli: str, tmp: Path) -> None:
    rng = random.Random(99441122)
    # High-entropy noise at q=98 generates dense 0xff 0x00 byte-stuffing across 4-byte boundaries.
    for idx, (w, h, subsamp) in enumerate([
        (17, 13, 0),  # 4:4:4
        (33, 19, 1),  # 4:2:2
        (65, 49, 2),  # 4:2:0
        (127, 65, 2), # 4:2:0 larger
    ]):
        arr = bytes(rng.randrange(256) for _ in range(w * h * 3))
        im = Image.frombytes("RGB", (w, h), arr)
        buf = io.BytesIO()
        im.save(buf, format="JPEG", quality=98, subsampling=subsamp, optimize=False)
        jpg = buf.getvalue()
        # Confirm fixture actually contains dense 0xff 0x00 byte stuffing.
        stuffed = jpg.count(b"\xff\x00")
        assert stuffed >= 10, f"fixture {idx} has too few stuffed 0xff00 bytes: {stuffed}"

        jpg_path = tmp / f"noise_{idx}.jpg"
        out_path = tmp / f"noise_{idx}.rgba"
        jpg_path.write_bytes(jpg)
        res = run_cli(cli, tmp, ["jpeg-decode", jpg_path.name, out_path.name])
        assert res.returncode == 0, f"jpeg noise_{idx} failed: {res.stdout!r} {res.stderr!r}"
        got = out_path.read_bytes()
        if shutil.which("djpeg"):
            ppm = tmp / f"noise_{idx}.ppm"
            subprocess.check_call(["djpeg", "-nosmooth", "-outfile", str(ppm), str(jpg_path)])
            ref = Image.open(ppm).convert("RGBA").tobytes()
            max_mae, max_px = 0.5, 4
        else:
            ref = Image.open(jpg_path).convert("RGBA").tobytes()
            max_mae, max_px = (1.5, 18) if subsamp == 0 else (15.0, 96)
        assert len(got) == len(ref) == w * h * 4
        mae = sum(abs(a - b) for a, b in zip(got, ref)) / len(ref)
        max_diff = max(abs(a - b) for a, b in zip(got, ref))
        assert mae < max_mae and max_diff <= max_px, f"jpeg noise_{idx}: MAE={mae:.3f} max={max_diff}"

        # Also exercise moved convert_jpeg_ycbcr_packed_to_rgba via jpeg-decode-gpu.
        if idx == 2:
            gpu_out = tmp / f"noise_{idx}_gpu.rgba"
            rg = run_cli(cli, tmp, ["jpeg-decode-gpu", jpg_path.name, gpu_out.name])
            assert rg.returncode == 0, f"jpeg-decode-gpu failed: {rg.stdout!r} {rg.stderr!r}"
            got_gpu = gpu_out.read_bytes()
            assert len(got_gpu) == len(ref)
            gmae = sum(abs(a - b) for a, b in zip(got_gpu, ref)) / len(ref)
            assert gmae < max_mae, f"jpeg-decode-gpu MAE={gmae:.3f}"

        # Truncate right around the 4-byte refill window before EOI.
        if idx == 0:
            for cut in (1, 2, 3, 4, 5, 10):
                tpath = tmp / f"trunc_{cut}.jpg"
                tpath.write_bytes(jpg[:-cut])
                rt = run_cli(cli, tmp, ["jpeg-decode", tpath.name, f"trunc_{cut}.rgba"])
                assert rt.returncode == 1, f"trunc_{cut} unexpected rc={rt.returncode}"
                assert b"ERR " in rt.stderr, f"trunc_{cut} missing ERR: {rt.stderr!r}"
                assert b"trap" not in rt.stderr.lower() and b"panic" not in rt.stderr.lower(), (
                    f"trunc_{cut} panicked: {rt.stderr!r}"
                )
    print("PASS jpeg_4byte_refill_and_truncation (4 high-entropy stuffed JPEGs + 6 tail truncations)")


def test_opus_probe_and_chain_adversarial(cli: str, tmp: Path) -> None:
    # Build minimal valid OpusHead + OpusTags + 1-packet silence frame (20ms 48kHz mono, TOC=0xf8).
    head_fam0 = struct.pack("<8sBBHIhB", b"OpusHead", 1, 1, 0, 48000, 0, 0)
    tags = struct.pack("<8sII", b"OpusTags", 0, 0)
    pkt = bytes([0xF8, 0xFF, 0xFE])  # valid 1-frame 20ms FB mono TOC

    link1 = (
        make_ogg_page([head_fam0], serial=0x1111, seq=0, granule=0, hdr_type=0x02)
        + make_ogg_page([tags], serial=0x1111, seq=1, granule=0, hdr_type=0x00)
        + make_ogg_page([pkt], serial=0x1111, seq=2, granule=960, hdr_type=0x04)
    )
    # 1. Valid single stream probe + decode control.
    ok_path = tmp / "ok.opus"
    ok_path.write_bytes(link1)
    assert run_cli(cli, tmp, ["opus-probe", ok_path.name]).returncode == 0
    assert run_cli(cli, tmp, ["opus-decode", ok_path.name, "ok.wav"]).returncode == 0

    # 2. Chained link2 with corrupted CRC on BOS OpusHead must fail InvalidChecksum (no skip!).
    link2 = (
        make_ogg_page([head_fam0], serial=0x2222, seq=0, granule=0, hdr_type=0x02)
        + make_ogg_page([tags], serial=0x2222, seq=1, granule=0, hdr_type=0x00)
        + make_ogg_page([pkt], serial=0x2222, seq=2, granule=960, hdr_type=0x04)
    )
    bad_link2 = bytearray(link2)
    bad_link2[22] ^= 0xFF
    bad_chain_path = tmp / "bad_chain.opus"
    bad_chain_path.write_bytes(link1 + bytes(bad_link2))
    r_probe = run_cli(cli, tmp, ["opus-probe", bad_chain_path.name])
    assert r_probe.returncode == 1 and b"InvalidChecksum" in r_probe.stderr, (
        f"bad link2 CRC probe: rc={r_probe.returncode} err={r_probe.stderr!r}"
    )
    r_dec = run_cli(cli, tmp, ["opus-decode", bad_chain_path.name, "bc.wav"])
    assert r_dec.returncode == 1 and b"InvalidChecksum" in r_dec.stderr, (
        f"bad link2 CRC decode: rc={r_dec.returncode} err={r_dec.stderr!r}"
    )
    r_chain_bad = run_cli(cli, tmp, ["opus-chain", bad_chain_path.name, "bc_chain.wav"])
    assert r_chain_bad.returncode == 1 and b"InvalidChecksum" in r_chain_bad.stderr, (
        f"bad link2 CRC opus-chain: rc={r_chain_bad.returncode} err={r_chain_bad.stderr!r}"
    )

    # 2b. Valid 2-link chain succeeds; duplicate serial rejected; serial selection works.
    ok_chain = tmp / "ok_chain.opus"
    ok_chain.write_bytes(link1 + link2)
    r_chain_ok = run_cli(cli, tmp, ["opus-chain", ok_chain.name, "ok_chain.wav"])
    assert r_chain_ok.returncode == 0, f"ok opus-chain failed: {r_chain_ok.stdout!r} {r_chain_ok.stderr!r}"
    dup_chain = tmp / "dup_chain.opus"
    dup_chain.write_bytes(link1 + link1)
    r_dup = run_cli(cli, tmp, ["opus-chain", dup_chain.name, "dup.wav"])
    assert r_dup.returncode == 1 and b"InvalidHeader" in r_dup.stderr, (
        f"dup serial chain: rc={r_dup.returncode} err={r_dup.stderr!r}"
    )
    r_ps = run_cli(cli, tmp, ["opus-probe-serial", ok_chain.name, str(0x2222)])
    assert r_ps.returncode == 0, f"opus-probe-serial failed: {r_ps.stderr!r}"
    r_ds = run_cli(cli, tmp, ["opus-decode-serial", ok_chain.name, str(0x2222), "s2.wav"])
    assert r_ds.returncode == 0, f"opus-decode-serial failed: {r_ds.stderr!r}"

    # 3. Mapping family 2: validate_stream_map allows probe (valid map) while decode rejects UnsupportedFeature.
    head_fam2 = struct.pack("<8sBBHIhBBBB", b"OpusHead", 1, 1, 0, 48000, 0, 2, 1, 0, 0)
    fam2 = (
        make_ogg_page([head_fam2], serial=0x3333, seq=0, granule=0, hdr_type=0x02)
        + make_ogg_page([tags], serial=0x3333, seq=1, granule=0, hdr_type=0x00)
        + make_ogg_page([pkt], serial=0x3333, seq=2, granule=960, hdr_type=0x04)
    )
    fam2_path = tmp / "fam2.opus"
    fam2_path.write_bytes(fam2)
    r_f2p = run_cli(cli, tmp, ["opus-probe", fam2_path.name])
    assert r_f2p.returncode == 0, f"fam2 probe unexpected fail: {r_f2p.stderr!r}"
    r_f2d = run_cli(cli, tmp, ["opus-decode", fam2_path.name, "f2.wav"])
    assert r_f2d.returncode == 1 and b"UnsupportedFeature" in r_f2d.stderr, (
        f"fam2 decode: rc={r_f2d.returncode} err={r_f2d.stderr!r}"
    )

    # 4. Truncated Ogg headers / bodies reject cleanly with Truncated.
    for tag, blob in [
        ("hdr26", link1[:26]),
        ("segtbl", link1[:27]),
        ("body_m1", link1[:-1]),
    ]:
        tp = tmp / f"{tag}.opus"
        tp.write_bytes(blob)
        rt = run_cli(cli, tmp, ["opus-probe", tp.name])
        assert rt.returncode == 1 and b"Truncated" in rt.stderr, (
            f"{tag}: rc={rt.returncode} err={rt.stderr!r}"
        )
    print("PASS opus_probe_and_chain_adversarial (CRC, family 2 split, truncations)")


def main() -> int:
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} /path/to/media_cli", file=sys.stderr)
        return 2
    cli = os.path.abspath(sys.argv[1])
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        test_png_paeth_all_ties(cli, tmp)
        test_jpeg_4byte_refill_and_truncation(cli, tmp)
        test_opus_probe_and_chain_adversarial(cli, tmp)
    print("ALL HELIUM D09 COMPLETE REVIEW TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
