#!/usr/bin/env python3
"""Independent adversarial review suite for Helium D09 media closures (fff852ee vs 63495054).

Written from the implementation diff alone (before reading test_helium_d09.py or the
author's evidence markdown) to probe boundary, security, spec, and error-handling gaps:
  1. MP4 multi-stsd (stsc/tfhd/trex bounds, mixed codec, truncation, trailing bytes,
     SPS-id switch, AV1 inter-frame across descriptor switch, fragmented reset)
  2. Ogg/Opus serial filtering (serial=0, CRC on unselected vs selected, non-BOS,
     non-Opus BOS, missing serial, truncated EOS, interleaved diff ch/pre-skip, chain)
  3. SVG CSS3 cascade (!important matrix, currentColor same-element order, <use>
     ancestor-stack integrity, <use> cycles, nested descendants, XSS/scheme rejection)
  4. OpenType CFF v1 + GSUB 2/3/5/6 (cubic extrema, empty glyph, >i16 coord overflow,
     subr depth & fanout bombs, stack underflow/overflow, malformed headers, GSUB 2
     capacity boundary, GSUB 3 empty alt, GSUB 5/6 boundaries, Extension-7-wrapped
     recursive child, font-gsub leakage via Ext-7, ligature shift inside GSUB 5/6)
  5. AVIF @cpu_gpu wiring (1x1, 3x5, 7x1, 1x7, full-range byte-exact, 10-bit byte-exact,
     BT.601/BT.709/BT.2020 parity vs decode_avif and ffmpeg)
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


def ffmpeg(*args: str) -> bytes:
    return subprocess.check_output(["ffmpeg", "-loglevel", "error", *args])


def be16(v: int) -> bytes:
    return struct.pack(">H", v)


def be32(v: int) -> bytes:
    return struct.pack(">I", v)


def be64(v: int) -> bytes:
    return struct.pack(">Q", v)


def box(tag: bytes, body: bytes) -> bytes:
    return be32(8 + len(body)) + tag + body


def iter_boxes(buf: bytes, start: int = 0, end: int | None = None):
    if end is None:
        end = len(buf)
    p = start
    while p + 8 <= end:
        sz = struct.unpack_from(">I", buf, p)[0]
        tag = buf[p + 4 : p + 8]
        hdr = 8
        if sz == 1:
            sz = struct.unpack_from(">Q", buf, p + 8)[0]
            hdr = 16
        elif sz == 0:
            sz = end - p
        yield p, p + hdr, p + sz, tag
        p += sz


def find_box_path(buf: bytes, path: list[bytes], start: int = 0, end: int | None = None):
    for bs, body, be, tag in iter_boxes(buf, start, end):
        if tag == path[0]:
            if len(path) == 1:
                return bs, body, be
            sub = find_box_path(buf, path[1:], body, be)
            if sub is not None:
                return sub
    return None


def rebuild_box(buf: bytes, path: list[bytes], fn, start: int = 0, end: int | None = None) -> bytes:
    if end is None:
        end = len(buf)
    out = bytearray()
    for bs, body, be, tag in iter_boxes(buf, start, end):
        if tag == path[0]:
            if len(path) == 1:
                new_body = fn(buf[body:be])
                out += box(tag, new_body)
            else:
                new_inner = rebuild_box(buf, path[1:], fn, body, be)
                out += box(tag, new_inner)
        else:
            out += buf[bs:be]
    return bytes(out)


def expect_err(cli: str, cwd: Path, args: list[str], want: str | None, label: str) -> None:
    r = run_cli(cli, cwd, args)
    err = r.stderr.decode("utf-8", "replace").strip()
    if r.returncode != 1:
        raise AssertionError(f"[{label}] expected rc=1 ({want}), got rc={r.returncode} out={r.stdout!r} err={err!r}")
    if want is not None and want not in err:
        raise AssertionError(f"[{label}] expected {want!r} in stderr, got {err!r}")


# ==============================================================================
# 1. MP4 multi-stsd adversarial checks
# ==============================================================================

def patch_avcc_sps_id(avcc_body: bytes, new_id: int) -> bytes:
    """Rewrite sps_id (only works for id=0 -> id=1 on 1-bit exp-golomb prefix when aligned)."""
    assert avcc_body[0] == 1 and avcc_body[5] == 0xE1
    sps_len = struct.unpack_from(">H", avcc_body, 6)[0]
    sps = bytearray(avcc_body[8 : 8 + sps_len])
    # Baseline SPS byte layout: nal(1) profile(1) compat(1) level(1) -> seq_parameter_set_id ue(v) at byte 4
    # In baseline (profile=66), byte 4 MSB starts with '1' (ue(0)). Replace first '1' bit with '010' (ue(1))
    # by rebuilding the bit stream of the RBSP payload (unescape emulation prevention bytes first).
    raw_sps = bytes(sps[1:])
    rbsp = bytearray()
    i = 0
    while i < len(raw_sps):
        if i + 2 < len(raw_sps) and raw_sps[i] == 0 and raw_sps[i + 1] == 0 and raw_sps[i + 2] == 3:
            rbsp += b"\x00\x00"
            i += 3
        else:
            rbsp.append(raw_sps[i])
            i += 1
    bits = "".join(f"{b:08b}" for b in rbsp)
    # Strip trailing RBSP stop bit '1' + trailing '0's
    stop = bits.rfind("1")
    payload = bits[:stop]
    # Header bytes 0..24 bits = profile, compat, level
    prefix = payload[:24]
    rest = payload[24:]
    assert rest.startswith("1"), f"expected ue(0) SPS id, got {rest[:8]}"
    # ue(1) = "010"
    new_ue = "010" if new_id == 1 else "1"
    new_payload = prefix + new_ue + rest[1:]
    # Also note PPS references pic_parameter_set_id/seq_parameter_set_id!
    new_bits = new_payload + "1"
    while len(new_bits) % 8 != 0:
        new_bits += "0"
    new_rbsp = bytes(int(new_bits[j : j + 8], 2) for j in range(0, len(new_bits), 8))
    new_ebsp = bytearray([sps[0]])
    zeros = 0
    for b in new_rbsp:
        if zeros >= 2 and b <= 3:
            new_ebsp.append(3)
            zeros = 0
        new_ebsp.append(b)
        zeros = zeros + 1 if b == 0 else 0

    # Rebuild PPS so its sps_id matches new_id as well.
    p = 8 + sps_len
    assert avcc_body[p] == 1
    pps_len = struct.unpack_from(">H", avcc_body, p + 1)[0]
    pps = bytes(avcc_body[p + 3 : p + 3 + pps_len])
    pps_raw = pps[1:]
    pps_rbsp = bytearray()
    i = 0
    while i < len(pps_raw):
        if i + 2 < len(pps_raw) and pps_raw[i] == 0 and pps_raw[i + 1] == 0 and pps_raw[i + 2] == 3:
            pps_rbsp += b"\x00\x00"
            i += 3
        else:
            pps_rbsp.append(pps_raw[i])
            i += 1
    pbits = "".join(f"{b:08b}" for b in pps_rbsp)
    pstop = pbits.rfind("1")
    ppay = pbits[:pstop]
    assert ppay.startswith("11"), f"expected pps_id=0 sps_id=0, got {ppay[:8]}"
    new_ppay = "1" + new_ue + ppay[2:]
    new_pbits = new_ppay + "1"
    while len(new_pbits) % 8 != 0:
        new_pbits += "0"
    new_prbsp = bytes(int(new_pbits[j : j + 8], 2) for j in range(0, len(new_pbits), 8))
    new_pebsp = bytearray([pps[0]])
    zeros = 0
    for b in new_prbsp:
        if zeros >= 2 and b <= 3:
            new_pebsp.append(3)
            zeros = 0
        new_pebsp.append(b)
        zeros = zeros + 1 if b == 0 else 0

    tail = avcc_body[p + 3 + pps_len :]
    return avcc_body[:6] + be16(len(new_ebsp)) + bytes(new_ebsp) + b"\x01" + be16(len(new_pebsp)) + bytes(new_pebsp) + tail


def test_mp4_multi_stsd(cli: str, root: Path, failures: list[str]) -> None:
    def check(label: str, fn) -> None:
        try:
            fn()
            print(f"  [PASS] mp4: {label}", flush=True)
        except Exception as exc:
            failures.append(f"mp4/{label}: {exc}")
            print(f"  [FAIL] mp4: {label}: {exc}", flush=True)

    # Generate 2-frame baseline H.264 MP4 with 2 IDR keyframes.
    base_mp4 = root / "base_h264.mp4"
    ffmpeg(
        "-f", "lavfi", "-i", "testsrc=size=32x32:rate=1:duration=2",
        "-pix_fmt", "yuv420p", "-c:v", "libx264", "-profile:v", "baseline",
        "-g", "1", "-bf", "0", "-threads", "1", "-movflags", "+faststart",
        str(base_mp4),
    )
    base_data = base_mp4.read_bytes()
    out_yuv = root / "mp4_out.yuv"
    src_mp4 = root / "mp4_case.mp4"

    # Control: single-stsd baseline decodes cleanly and matches ffmpeg.
    def control():
        ref = ffmpeg("-i", str(base_mp4), "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
        src_mp4.write_bytes(base_data)
        r = run_cli(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name])
        assert r.returncode == 0, r.stderr
        assert out_yuv.read_bytes() == ref, "base mp4-h264 mismatch vs ffmpeg"
    check("control single-stsd h264", control)

    # Extract stsd entry 1 bytes and construct variants.
    stsd_loc = find_box_path(base_data, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"])
    assert stsd_loc is not None
    _, stsd_body_s, stsd_body_e = stsd_loc
    stsd_body = base_data[stsd_body_s:stsd_body_e]
    assert struct.unpack_from(">I", stsd_body, 4)[0] == 1
    entry1 = stsd_body[8:]
    assert entry1[4:8] == b"avc1"

    def make_multi(entries: list[bytes], stsc_rows: list[tuple[int, int, int]] | None = None, trailing: bytes = b"") -> bytes:
        old_m = find_box_path(base_data, [b"moov"])
        mdat_l = find_box_path(base_data, [b"mdat"])
        stco_l = find_box_path(base_data, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"])
        assert old_m is not None and mdat_l is not None and stco_l is not None
        old_mlen = old_m[2] - old_m[0]
        old_n = struct.unpack_from(">I", base_data, stco_l[1] + 4)[0]
        old_offs = [struct.unpack_from(">I", base_data, stco_l[1] + 8 + 4 * k)[0] for k in range(old_n)]

        def mod_stsd(_old: bytes) -> bytes:
            return be32(0) + be32(len(entries)) + b"".join(entries) + trailing
        d = rebuild_box(base_data, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"], mod_stsd)
        if stsc_rows is not None:
            def mod_stsc(_old: bytes) -> bytes:
                return be32(0) + be32(len(stsc_rows)) + b"".join(be32(a) + be32(b) + be32(c) for a, b, c in stsc_rows)
            d = rebuild_box(d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsc"], mod_stsc)
        if old_m[0] < mdat_l[0]:
            new_m = find_box_path(d, [b"moov"])
            assert new_m is not None
            delta = (new_m[2] - new_m[0]) - old_mlen
            if delta:
                d = rebuild_box(
                    d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
                    lambda _: be32(0) + be32(old_n) + b"".join(be32(o + delta) for o in old_offs),
                )
        return d

    # Fail-closed cases:
    def stsd_zero():
        d = make_multi([])
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "InvalidHeader", "stsd count=0")
    check("stsd entry_count=0 rejected", stsd_zero)

    def stsd_truncated():
        d = make_multi([entry1, entry1[:30]])
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], None, "stsd truncated entry2")
    check("stsd truncated entry2 rejected", stsd_truncated)

    def stsd_trailing():
        d = make_multi([entry1, entry1], trailing=b"\x00\x00\x00\x00")
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "UnsupportedFeature", "stsd trailing")
    check("stsd trailing bytes rejected", stsd_trailing)

    def stsd_mixed_codec():
        e2 = bytearray(entry1)
        e2[4:8] = b"av01"
        d = make_multi([entry1, bytes(e2)])
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "UnsupportedFeature", "mixed avc1+av01")
    check("stsd mixed codec avc1+av01 rejected", stsd_mixed_codec)

    def stsd_dim_mismatch():
        e2 = bytearray(entry1)
        e2[8 + 24 : 8 + 26] = be16(48)
        d = make_multi([entry1, bytes(e2)])
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "InvalidDimensions", "dim mismatch")
    check("stsd dimension mismatch rejected", stsd_dim_mismatch)

    def stsd_dref2():
        e2 = bytearray(entry1)
        e2[8 + 6 : 8 + 8] = be16(2)
        d = make_multi([entry1, bytes(e2)])
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "UnsupportedFeature", "dref=2")
    check("stsd data_reference_index=2 rejected", stsd_dref2)

    def stsc_idx0():
        d = make_multi([entry1, entry1], stsc_rows=[(1, 1, 0)])
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "InvalidData", "stsc desc=0")
    check("stsc sample_description_index=0 rejected", stsc_idx0)

    def stsc_idx_oob():
        d = make_multi([entry1, entry1], stsc_rows=[(1, 1, 3)])
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "InvalidData", "stsc desc=3 > 2")
    check("stsc sample_description_index=3 (>2) rejected", stsc_idx_oob)

    # Distinct SPS ID on entry 2 (sps_id=0 in entry 1, sps_id=1 in entry 2) switching on sample 2 (IDR).
    def stsd_distinct_sps_id():
        inner = entry1[8 + 78 :]
        avcc_loc = find_box_path(inner, [b"avcC"])
        assert avcc_loc is not None
        _, ab, ae = avcc_loc
        new_avcc = patch_avcc_sps_id(inner[ab:ae], 1)
        e2_inner = rebuild_box(inner, [b"avcC"], lambda _: new_avcc)
        e2 = box(b"avc1", entry1[8 : 8 + 78] + e2_inner)
        # Split into 2 chunks if libx264 packed both frames into 1 chunk.
        d = make_multi([entry1, e2])
        stco_loc = find_box_path(d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"])
        stsz_loc = find_box_path(d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsz"])
        assert stco_loc is not None and stsz_loc is not None
        nchunks = struct.unpack_from(">I", d, stco_loc[1] + 4)[0]
        old_offs = [struct.unpack_from(">I", d, stco_loc[1] + 8 + 4 * k)[0] for k in range(nchunks)]
        sz0 = struct.unpack_from(">I", d, stsz_loc[1] + 12)[0]
        old_m = find_box_path(d, [b"moov"])
        mdat_l = find_box_path(d, [b"mdat"])
        assert old_m is not None and mdat_l is not None
        old_mlen = old_m[2] - old_m[0]
        d = rebuild_box(
            d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsc"],
            lambda _: be32(0) + be32(2) + be32(1) + be32(1) + be32(1) + be32(2) + be32(1) + be32(2),
        )
        if nchunks == 1:
            new_offs = [old_offs[0], old_offs[0] + sz0]
        else:
            new_offs = old_offs
        d = rebuild_box(
            d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
            lambda _: be32(0) + be32(len(new_offs)) + b"".join(be32(o) for o in new_offs),
        )
        if old_m[0] < mdat_l[0]:
            new_m = find_box_path(d, [b"moov"])
            assert new_m is not None
            delta = (new_m[2] - new_m[0]) - old_mlen
            if delta:
                d = rebuild_box(
                    d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
                    lambda _: be32(0) + be32(len(new_offs)) + b"".join(be32(o + delta) for o in new_offs),
                )
        src_mp4.write_bytes(d)
        r = run_cli(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name])
        assert r.returncode == 0, (
            f"multi-stsd switch between IDR samples with sps_id=0 and sps_id=1 failed: "
            f"rc={r.returncode} err={r.stderr.decode('utf-8','replace').strip()}"
        )
    check("multi-stsd h264 IDR switching sps_id=0 -> sps_id=1", stsd_distinct_sps_id)

    # Fragmented MP4 tests: tfhd desc=0, tfhd desc>count, trex desc>count, switching 1->2->1 (default reset).
    frag_mp4 = root / "frag_h264.mp4"
    ffmpeg(
        "-i", str(base_mp4), "-map", "0:v", "-c", "copy",
        "-movflags", "frag_keyframe+empty_moov+default_base_moof",
        str(frag_mp4),
    )
    fdata = frag_mp4.read_bytes()
    moof_locs = [x for x in iter_boxes(fdata) if x[3] == b"moof"]
    assert len(moof_locs) == 2, f"expected 2 moof boxes, got {len(moof_locs)}"
    ref_frag = ffmpeg("-i", str(frag_mp4), "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")

    def patch_frag_desc(data: bytes, moof_idx: int, new_desc: int | None, trex_desc: int | None = None, entry_count: int = 2) -> bytes:
        # Step 1: update stsd to entry_count copies of entry1 (and optionally trex default_sample_description_index).
        fstsd = find_box_path(data, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"])
        assert fstsd is not None
        _, fsb, fse = fstsd
        fe1 = data[fsb + 8 : fse]
        old_moov = find_box_path(data, [b"moov"])
        assert old_moov is not None
        old_moov_len = old_moov[2] - old_moov[0]

        def mod_stsd(_old: bytes) -> bytes:
            return be32(0) + be32(entry_count) + fe1 * entry_count
        d = rebuild_box(data, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"], mod_stsd)
        if trex_desc is not None:
            def mod_trex(old: bytes) -> bytes:
                b = bytearray(old)
                b[8:12] = be32(trex_desc)
                return bytes(b)
            d = rebuild_box(d, [b"moov", b"mvex", b"trex"], mod_trex)

        new_moov = find_box_path(d, [b"moov"])
        assert new_moov is not None
        delta_moov = (new_moov[2] - new_moov[0]) - old_moov_len

        # Step 2: rebuild moofs, adjusting trun data_offset if tfhd size changes.
        if new_desc is not None:
            out = bytearray()
            seen_moof = 0
            for bs, body, be, tag in iter_boxes(d):
                if tag == b"moof":
                    if seen_moof == moof_idx:
                        moof_body = d[body:be]
                        tfhd_loc = find_box_path(moof_body, [b"traf", b"tfhd"])
                        assert tfhd_loc is not None
                        _, tb, te = tfhd_loc
                        tfhd = moof_body[tb:te]
                        flags = struct.unpack_from(">I", tfhd, 0)[0]
                        if flags & 2:
                            new_tfhd = tfhd[:8] + be32(new_desc) + tfhd[12:]
                            grow = 0
                        else:
                            new_tfhd = be32(flags | 2) + tfhd[4:8] + be32(new_desc) + tfhd[8:]
                            grow = 4
                        new_mb = rebuild_box(moof_body, [b"traf", b"tfhd"], lambda _: new_tfhd)
                        if grow:
                            trun_loc = find_box_path(new_mb, [b"traf", b"trun"])
                            assert trun_loc is not None
                            _, rb, re_ = trun_loc
                            tr = new_mb[rb:re_]
                            tflags = struct.unpack_from(">I", tr, 0)[0]
                            if tflags & 1:
                                old_off = struct.unpack_from(">i", tr, 8)[0]
                                new_tr = tr[:8] + struct.pack(">i", old_off + grow) + tr[12:]
                                new_mb = rebuild_box(new_mb, [b"traf", b"trun"], lambda _: new_tr)
                        out += box(b"moof", new_mb)
                    else:
                        out += d[bs:be]
                    seen_moof += 1
                else:
                    out += d[bs:be]
            d = bytes(out)
        old_moofs = [bs for bs, _body, _be, tag in iter_boxes(data) if tag == b"moof"]
        new_moofs = [bs for bs, _body, _be, tag in iter_boxes(d) if tag == b"moof"]
        if len(old_moofs) == len(new_moofs) and old_moofs != new_moofs:
            moof_map = dict(zip(old_moofs, new_moofs))
            fixed_root = bytearray()
            for bs, body, be_, tag in iter_boxes(d):
                if tag == b"mfra":
                    mfra_out = bytearray()
                    for mbs, mbody, mbe, mtag in iter_boxes(d[body:be_]):
                        if mtag == b"tfra" and mbe - mbody >= 16:
                            tb = bytearray(d[body + mbody : body + mbe])
                            ver = tb[0]
                            sizes = struct.unpack_from(">I", tb, 8)[0]
                            traf_sz = ((sizes >> 4) & 3) + 1
                            trun_sz = ((sizes >> 2) & 3) + 1
                            samp_sz = (sizes & 3) + 1
                            cnt = struct.unpack_from(">I", tb, 12)[0]
                            pos = 16
                            step = (16 if ver == 1 else 8) + traf_sz + trun_sz + samp_sz
                            for _ in range(cnt):
                                if pos + step > len(tb):
                                    break
                                off_pos = pos + (8 if ver == 1 else 4)
                                fmt = ">Q" if ver == 1 else ">I"
                                old_off = struct.unpack_from(fmt, tb, off_pos)[0]
                                if old_off in moof_map:
                                    struct.pack_into(fmt, tb, off_pos, moof_map[old_off])
                                pos += step
                            mfra_out += box(b"tfra", bytes(tb))
                        else:
                            mfra_out += d[body + mbs : body + mbe]
                    fixed_root += box(b"mfra", bytes(mfra_out))
                else:
                    fixed_root += d[bs:be_]
            d = bytes(fixed_root)
        _ = delta_moov
        return d

    def frag_desc0():
        d = patch_frag_desc(fdata, 1, 0, entry_count=2)
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "InvalidData", "tfhd desc=0")
    check("fragmented tfhd desc=0 rejected", frag_desc0)

    def frag_desc_oob():
        d = patch_frag_desc(fdata, 1, 3, entry_count=2)
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "InvalidData", "tfhd desc=3")
    check("fragmented tfhd desc=3 (>2) rejected", frag_desc_oob)

    def frag_trex_oob():
        d = patch_frag_desc(fdata, 0, None, trex_desc=2, entry_count=1)
        src_mp4.write_bytes(d)
        expect_err(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name], "InvalidData", "trex desc=2 > 1")
    check("fragmented trex desc=2 (>1) rejected", frag_trex_oob)

    def frag_switch():
        d = patch_frag_desc(fdata, 0, 2, trex_desc=1, entry_count=2)
        # Fragment 0 explicitly sets desc=2; fragment 1 omits flag 0x02 so it must reset to trex desc=1.
        src_mp4.write_bytes(d)
        r = run_cli(cli, root, ["mp4-h264", src_mp4.name, out_yuv.name])
        assert r.returncode == 0, r.stderr
        assert out_yuv.read_bytes() == ref_frag, "frag switch mismatch vs ffmpeg"
    check("fragmented tfhd switches 2 -> default(1) exact vs ffmpeg", frag_switch)

    # Multi-stsd AV1 where sample 0 (keyframe) uses desc=1 and sample 1 (inter frame) uses desc=2.
    def av1_inter_switch():
        av1_mp4 = root / "base_av1.mp4"
        ffmpeg(
            "-f", "lavfi", "-i", "testsrc=size=32x32:rate=1:duration=2",
            "-pix_fmt", "yuv420p", "-c:v", "libsvtav1", "-g", "10",
            str(av1_mp4),
        )
        av1_data = av1_mp4.read_bytes()
        av1_ref = ffmpeg("-i", str(av1_mp4), "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
        ast = find_box_path(av1_data, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"])
        assert ast is not None
        ae1 = av1_data[ast[1] + 8 : ast[2]]
        # Confirm 2 chunks or skip splitting if 1 chunk.
        d = rebuild_box(
            av1_data, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"],
            lambda _: be32(0) + be32(2) + ae1 + ae1,
        )
        # Switch sample 2 to desc 2 (requires chunk 2; rewrite stco if 1 chunk).
        stco_l = find_box_path(d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"])
        assert stco_l is not None
        nchunks = struct.unpack_from(">I", d, stco_l[1] + 4)[0]
        old_offs = [struct.unpack_from(">I", d, stco_l[1] + 8 + 4 * k)[0] for k in range(nchunks)]
        old_m = find_box_path(d, [b"moov"])
        mdat_l = find_box_path(d, [b"mdat"])
        assert old_m is not None and mdat_l is not None
        old_mlen = old_m[2] - old_m[0]
        stsz_l = find_box_path(d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsz"])
        assert stsz_l is not None
        sz0 = struct.unpack_from(">I", d, stsz_l[1] + 12)[0]
        c0 = old_offs[0]
        d = rebuild_box(
            d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsc"],
            lambda _: be32(0) + be32(2) + be32(1) + be32(1) + be32(1) + be32(2) + be32(1) + be32(2),
        )
        if nchunks == 1:
            d = rebuild_box(
                d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
                lambda _: be32(0) + be32(2) + be32(c0) + be32(c0 + sz0),
            )
            new_m = find_box_path(d, [b"moov"])
            assert new_m is not None
            delta = (new_m[2] - new_m[0]) - old_mlen if old_m[0] < mdat_l[0] else 0
            if delta:
                d = rebuild_box(
                    d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
                    lambda _: be32(0) + be32(2) + be32(c0 + delta) + be32(c0 + sz0 + delta),
                )
        else:
            new_m = find_box_path(d, [b"moov"])
            assert new_m is not None
            delta = (new_m[2] - new_m[0]) - old_mlen if old_m[0] < mdat_l[0] else 0
            if delta:
                d = rebuild_box(
                    d, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"],
                    lambda _: be32(0) + be32(nchunks) + b"".join(be32(o + delta) for o in old_offs),
                )
        src_mp4.write_bytes(d)
        r = run_cli(cli, root, ["mp4-av1", src_mp4.name, out_yuv.name])
        assert r.returncode == 0, f"AV1 inter-frame across stsd switch failed: {r.stderr.decode('utf-8','replace').strip()}"
        assert out_yuv.read_bytes() == av1_ref, "AV1 inter-frame switch output mismatch"
    check("multi-stsd av1 inter-frame across desc 1 -> 2", av1_inter_switch)


# ==============================================================================
# 2. Ogg/Opus explicit serial filtering
# ==============================================================================

def ogg_crc(data: bytes) -> int:
    c = 0
    for b in data:
        c ^= b << 24
        for _ in range(8):
            c = ((c << 1) ^ 0x04C11DB7) & 0xFFFFFFFF if (c & 0x80000000) else (c << 1) & 0xFFFFFFFF
    return c


def parse_ogg_pages(data: bytes) -> list[dict]:
    pages = []
    pos = 0
    while pos < len(data):
        assert data[pos : pos + 4] == b"OggS", f"bad magic at {pos}"
        ver = data[pos + 4]
        htype = data[pos + 5]
        granule, serial, seq, crc = struct.unpack_from("<QIII", data, pos + 6)
        nsegs = data[pos + 26]
        segs = list(data[pos + 27 : pos + 27 + nsegs])
        body_start = pos + 27 + nsegs
        body_len = sum(segs)
        body = data[body_start : body_start + body_len]
        pages.append({
            "ver": ver, "htype": htype, "granule": granule,
            "serial": serial, "seq": seq, "segs": segs, "body": body,
        })
        pos = body_start + body_len
    return pages


def build_ogg_page(body: bytes, segs: list[int], serial: int, seq: int, granule: int = 0, htype: int = 0, ver: int = 0, corrupt_crc: bool = False) -> bytes:
    hdr = bytearray(b"OggS" + bytes([ver, htype]) + struct.pack("<QIII", granule, serial, seq, 0) + bytes([len(segs)]) + bytes(segs))
    c = ogg_crc(bytes(hdr) + body)
    if corrupt_crc:
        c ^= 0xDEADBEEF
    hdr[22:26] = struct.pack("<I", c)
    return bytes(hdr) + body


def reserial_ogg(data: bytes, new_serial: int, extra_preskip: int = 0) -> bytes:
    pages = parse_ogg_pages(data)
    out = bytearray()
    for idx, pg in enumerate(pages):
        body = bytearray(pg["body"])
        gran = pg["granule"]
        if idx == 0 and body[:8] == b"OpusHead" and extra_preskip:
            old_ps = struct.unpack_from("<H", body, 10)[0]
            struct.pack_into("<H", body, 10, old_ps + extra_preskip)
        out += build_ogg_page(bytes(body), pg["segs"], new_serial, pg["seq"], gran, pg["htype"], pg["ver"])
    return bytes(out)


def test_opus_serial(cli: str, root: Path, failures: list[str]) -> None:
    def check(label: str, fn) -> None:
        try:
            fn()
            print(f"  [PASS] opus: {label}", flush=True)
        except Exception as exc:
            failures.append(f"opus/{label}: {exc}")
            print(f"  [FAIL] opus: {label}: {exc}", flush=True)

    mono_path = root / "mono.opus"
    stereo_path = root / "stereo.opus"
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:duration=0.25", "-ac", "1", "-c:a", "libopus", "-b:a", "32k", str(mono_path))
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=660:duration=0.25", "-ac", "2", "-c:a", "libopus", "-b:a", "64k", str(stereo_path))
    s_mono_0 = reserial_ogg(mono_path.read_bytes(), 0, extra_preskip=0)
    s_stereo_42 = reserial_ogg(stereo_path.read_bytes(), 42, extra_preskip=320)

    p_mono = parse_ogg_pages(s_mono_0)
    p_stereo = parse_ogg_pages(s_stereo_42)
    # Interleave pages strictly: mono[0], stereo[0], mono[1], stereo[1], ...
    mux = bytearray()
    for i in range(max(len(p_mono), len(p_stereo))):
        if i < len(p_mono):
            pg = p_mono[i]
            mux += build_ogg_page(pg["body"], pg["segs"], pg["serial"], pg["seq"], pg["granule"], pg["htype"], pg["ver"])
        if i < len(p_stereo):
            pg = p_stereo[i]
            mux += build_ogg_page(pg["body"], pg["segs"], pg["serial"], pg["seq"], pg["granule"], pg["htype"], pg["ver"])
    mux_bytes = bytes(mux)

    ogg_f = root / "test.ogg"
    pcm_solo = root / "solo.f32"
    pcm_mux = root / "mux.f32"

    def interleave_serial0_and_diff_preskip_ch():
        for ser, solo_b, want_ch in [(0, s_mono_0, 1), (42, s_stereo_42, 2)]:
            ogg_f.write_bytes(solo_b)
            rs = run_cli(cli, root, ["opus-decode-serial", ogg_f.name, str(ser), pcm_solo.name])
            assert rs.returncode == 0, (ser, rs.stderr)
            ogg_f.write_bytes(mux_bytes)
            rp = run_cli(cli, root, ["opus-probe-serial", ogg_f.name, str(ser)])
            assert rp.returncode == 0, (ser, rp.stderr)
            assert f"serial={ser} ch={want_ch}".encode() in rp.stdout, rp.stdout
            rm = run_cli(cli, root, ["opus-decode-serial", ogg_f.name, str(ser), pcm_mux.name])
            assert rm.returncode == 0, (ser, rm.stderr)
            assert pcm_mux.read_bytes() == pcm_solo.read_bytes(), f"mux != solo for serial {ser}"
            # Verify against libopus via ffmpeg for unmodified serial 0 mono stream.
            if ser == 0:
                ref_f32 = ffmpeg("-c:a", "libopus", "-i", str(mono_path), "-f", "f32le", "-ar", "48000", "-ac", "1", "-")
                obs = struct.unpack(f"<{len(pcm_mux.read_bytes()) // 4}f", pcm_mux.read_bytes())
                ref = struct.unpack(f"<{len(ref_f32) // 4}f", ref_f32)
                n = min(len(obs), len(ref))
                max_d = max(abs(obs[k] - ref[k]) for k in range(n))
                assert max_d < 0.05, f"libopus drift too high: {max_d}"
    check("interleaved serial=0 (mono) + serial=42 (stereo, +320 pre-skip) exact vs solo & libopus", interleave_serial0_and_diff_preskip_ch)

    def bad_crc_unselected():
        bad = bytearray()
        for i, pg in enumerate(p_mono):
            bad += build_ogg_page(pg["body"], pg["segs"], pg["serial"], pg["seq"], pg["granule"], pg["htype"], pg["ver"])
        # Corrupt CRC on unselected serial 42.
        pg = p_stereo[0]
        bad += build_ogg_page(pg["body"], pg["segs"], pg["serial"], pg["seq"], pg["granule"], pg["htype"], pg["ver"], corrupt_crc=True)
        ogg_f.write_bytes(bytes(bad))
        expect_err(cli, root, ["opus-decode-serial", ogg_f.name, "0", pcm_mux.name], "InvalidChecksum", "bad crc unselected")
        expect_err(cli, root, ["opus-probe-serial", ogg_f.name, "0"], "InvalidChecksum", "probe bad crc unselected")
    check("bad CRC on unselected stream rejected", bad_crc_unselected)

    def bad_crc_selected():
        bad = bytearray()
        pg0 = p_mono[0]
        bad += build_ogg_page(pg0["body"], pg0["segs"], pg0["serial"], pg0["seq"], pg0["granule"], pg0["htype"], pg0["ver"], corrupt_crc=True)
        ogg_f.write_bytes(bytes(bad))
        expect_err(cli, root, ["opus-decode-serial", ogg_f.name, "0", pcm_mux.name], "InvalidChecksum", "bad crc selected")
    check("bad CRC on selected stream rejected", bad_crc_selected)

    def non_bos_target():
        pg = build_ogg_page(p_stereo[0]["body"], p_stereo[0]["segs"], 99, 0, 0, htype=0)
        ogg_f.write_bytes(s_mono_0 + pg)
        expect_err(cli, root, ["opus-probe-serial", ogg_f.name, "99"], "InvalidHeader", "non-BOS target")
        expect_err(cli, root, ["opus-decode-serial", ogg_f.name, "99", pcm_mux.name], "InvalidHeader", "decode non-BOS target")
    check("non-BOS target serial rejected", non_bos_target)

    def non_opus_bos():
        vorb = b"\x01vorbis" + b"\x00" * 20
        pg = build_ogg_page(vorb, [len(vorb)], 77, 0, 0, htype=2)
        ogg_f.write_bytes(s_mono_0 + pg)
        expect_err(cli, root, ["opus-probe-serial", ogg_f.name, "77"], "InvalidHeader", "vorbis BOS")
    check("non-Opus BOS target serial rejected", non_opus_bos)

    def missing_serial():
        ogg_f.write_bytes(mux_bytes)
        expect_err(cli, root, ["opus-probe-serial", ogg_f.name, "12345"], "InvalidHeader", "missing serial")
        expect_err(cli, root, ["opus-decode-serial", ogg_f.name, "12345", pcm_mux.name], "InvalidHeader", "decode missing serial")
    check("missing serial rejected", missing_serial)

    def truncated_selected():
        # Drop EOS page of serial 42 while serial 0 stays complete.
        trunc = bytearray()
        for pg in p_mono:
            trunc += build_ogg_page(pg["body"], pg["segs"], pg["serial"], pg["seq"], pg["granule"], pg["htype"], pg["ver"])
        for pg in p_stereo[:-1]:
            trunc += build_ogg_page(pg["body"], pg["segs"], pg["serial"], pg["seq"], pg["granule"], pg["htype"], pg["ver"])
        ogg_f.write_bytes(bytes(trunc))
        expect_err(cli, root, ["opus-decode-serial", ogg_f.name, "42", pcm_mux.name], "Truncated", "truncated selected")
    check("truncated selected stream (missing EOS) rejected", truncated_selected)

    def chained_pick_second():
        ogg_f.write_bytes(s_mono_0 + s_stereo_42)
        rs = run_cli(cli, root, ["opus-decode-serial", ogg_f.name, "42", pcm_mux.name])
        assert rs.returncode == 0, rs.stderr
        ogg_f.write_bytes(s_stereo_42)
        rs2 = run_cli(cli, root, ["opus-decode-serial", ogg_f.name, "42", pcm_solo.name])
        assert rs2.returncode == 0, rs2.stderr
        assert pcm_mux.read_bytes() == pcm_solo.read_bytes(), "chained second stream mismatch"
    check("chained stream selects second link serial=42", chained_pick_second)


# ==============================================================================
# 3. SVG CSS3 cascade & security
# ==============================================================================

def test_svg_cascade(cli: str, root: Path, failures: list[str]) -> None:
    def check(label: str, fn) -> None:
        try:
            fn()
            print(f"  [PASS] svg: {label}", flush=True)
        except Exception as exc:
            failures.append(f"svg/{label}: {exc}")
            print(f"  [FAIL] svg: {label}: {exc}", flush=True)

    svg_f = root / "case.svg"
    out_raw = root / "svg.rgba"

    def render_px(body: str, w: int = 8, h: int = 8, x: int = 2, y: int = 2) -> tuple[int, int, int, int]:
        svg_f.write_text(f'<svg width="{w}" height="{h}">{body}</svg>', encoding="utf-8")
        r = run_cli(cli, root, ["svg-render", svg_f.name, out_raw.name])
        assert r.returncode == 0, f"svg failed: {r.stderr.decode('utf-8','replace').strip()}"
        buf = out_raw.read_bytes()
        o = (y * w + x) * 4
        return (buf[o], buf[o + 1], buf[o + 2], buf[o + 3])

    def expect_sec_or_invalid(body: str, label: str) -> None:
        svg_f.write_text(f'<svg width="8" height="8">{body}</svg>', encoding="utf-8")
        r = run_cli(cli, root, ["svg-render", svg_f.name, out_raw.name])
        err = r.stderr.decode("utf-8", "replace").strip()
        assert r.returncode == 1 and ("SecurityViolation" in err or "InvalidData" in err), (label, r.returncode, err)

    def expect_sec(body: str, label: str) -> None:
        svg_f.write_text(f'<svg width="8" height="8">{body}</svg>', encoding="utf-8")
        expect_err(cli, root, ["svg-render", svg_f.name, out_raw.name], "SecurityViolation", label)

    GREEN = (0, 255, 0, 255)
    BLUE = (0, 0, 255, 255)

    check("!important sheet beats normal inline", lambda: _eq(
        render_px('<style>rect { fill: #00ff00 !important; }</style><rect width="8" height="8" style="fill: #ff0000"/>'),
        GREEN,
    ))
    check("!important inline beats !important #id sheet", lambda: _eq(
        render_px('<style>#r { fill: #ff0000 !important; }</style><rect id="r" width="8" height="8" style="fill: #00ff00 ! IMPORTANT"/>'),
        GREEN,
    ))
    check("!important specificity (#id > .c > tag)", lambda: _eq(
        render_px('<style>#r { fill: #00ff00 !important; } rect.c { fill: #ff0000 !important; }</style><rect id="r" class="c" width="8" height="8"/>'),
        GREEN,
    ))
    check("!important source-order tie-break", lambda: _eq(
        render_px('<style>rect.c { fill: #ff0000 !important; } rect.c { fill: #00ff00 !important; }</style><rect class="c" width="8" height="8"/>'),
        GREEN,
    ))
    check("currentColor inherited across <g>", lambda: _eq(
        render_px('<g color="#00ff00"><rect width="8" height="8" fill="currentColor"/></g>'),
        GREEN,
    ))
    check("currentColor same-element style color after fill: currentColor", lambda: _eq(
        render_px('<rect color="#ff0000" width="8" height="8" style="fill: currentColor; color: #00ff00"/>'),
        GREEN,
    ))
    check("currentColor presentation fill sees inline color !important", lambda: _eq(
        render_px('<g color="#ff0000"><rect width="8" height="8" fill="currentColor" style="color: #00ff00 !important"/></g>'),
        GREEN,
    ))
    check("currentColor normal inline fill sees color !important", lambda: _eq(
        render_px('<rect width="8" height="8" style="fill: currentColor; color: #00ff00 !important"/>'),
        GREEN,
    ))
    check("descendant selector after self-closing <use/> inside <g.outer>", lambda: _eq(
        render_px(
            '<style>g.outer rect.inner { fill: #00ff00; } rect.inner { fill: #ff0000; }</style>'
            '<defs><rect id="t" width="1" height="1"/></defs>'
            '<g class="outer"><use href="#t"/><rect class="inner" width="8" height="8"/></g>'
        ),
        GREEN,
    ))
    check("descendant selector after non-self-closing <use></use> inside <g.outer>", lambda: _eq(
        render_px(
            '<style>g.outer rect.inner { fill: #00ff00; } rect.inner { fill: #ff0000; }</style>'
            '<defs><rect id="t" width="1" height="1"/></defs>'
            '<g class="outer"><use href="#t"></use><rect class="inner" width="8" height="8"/></g>'
        ),
        GREEN,
    ))
    check("svg rect descendant selector after root self-closing <use/>", lambda: _eq(
        render_px(
            '<style>svg rect.after { fill: #00ff00; } rect.after { fill: #ff0000; }</style>'
            '<defs><rect id="t" width="1" height="1"/></defs>'
            '<use href="#t"/><rect class="after" width="8" height="8"/>'
        ),
        GREEN,
    ))
    check("second <use/> inside <g.outer> still matches .outer rect", lambda: _eq(
        render_px(
            '<style>.outer rect { fill: #00ff00; } rect { fill: #ff0000; }</style>'
            '<defs><rect id="t" width="4" height="4"/></defs>'
            '<g class="outer"><use href="#t" x="0" y="0"/><use href="#t" x="2" y="2"/></g>',
            x=3, y=3,
        ),
        GREEN,
    ))
    check("nested descendant selector g.a g.b rect.c", lambda: _eq(
        render_px(
            '<style>g.a g.b rect.c { fill: #0000ff; } rect.c { fill: #ff0000; }</style>'
            '<g class="a"><g class="b"><rect class="c" width="8" height="8"/></g></g>'
        ),
        BLUE,
    ))

    def use_cycle():
        svg_f.write_text('<svg width="8" height="8"><defs><g id="a"><use href="#b"/></g><g id="b"><use href="#a"/></g></defs><use href="#a"/></svg>')
        expect_err(cli, root, ["svg-render", svg_f.name, out_raw.name], "InvalidData", "use cycle")
    check("deep <use> cycle rejected", use_cycle)

    # Double !important malformed value rejected
    def double_important():
        svg_f.write_text('<svg width="8" height="8"><rect width="8" height="8" style="fill: #00ff00 !important !important"/></svg>')
        expect_err(cli, root, ["svg-render", svg_f.name, out_raw.name], None, "double !important")
    check("malformed double !important rejected", double_important)

    # XSS / forbidden CSS vectors:
    for name, body in [
        ("style url(javascript:)", '<style>rect { fill: url(javascript:alert(1)); }</style><rect width="8" height="8"/>'),
        ("inline url(javascript:)", '<rect width="8" height="8" style="fill: url(javascript:alert(1))"/>'),
        ("style @import", '<style>@import url("https://evil.example/x.css"); rect { fill: #00ff00; }</style><rect width="8" height="8"/>'),
        ("style expression()", '<style>rect { fill: expression(alert(1)); }</style><rect width="8" height="8"/>'),
        ("inline expression()", '<rect width="8" height="8" style="fill: expression(alert(1))"/>'),
        ("style data: URL", '<style>rect { background: url(data:text/html,hi); }</style><rect width="8" height="8"/>'),
        ("CSS escape \\75rl(", '<style>rect { fill: \\75rl(javascript:alert(1)); }</style><rect width="8" height="8"/>'),
        ("comment obfuscation", '<style>rect { fill: u/*x*/rl(javascript:alert(1)); }</style><rect width="8" height="8"/>'),
        ("behavior property", '<rect width="8" height="8" style="behavior: x"/>'),
        ("-moz-binding property", '<rect width="8" height="8" style="-moz-binding: x"/>'),
        ("form-feed control char", '<rect width="8" height="8" style="fill: &#x0c;#00ff00"/>'),
        ("entity-encoded javascript:", '<style>rect { fill: &#x6a;avascript:alert(1); }</style><rect width="8" height="8"/>'),
        ("use href javascript:", '<use href="javascript:alert(1)"/>'),
    ]:
        if name == "form-feed control char":
            check(f"XSS blocked: {name}", lambda b=body, n=name: expect_sec_or_invalid(b, n))
        else:
            check(f"XSS blocked: {name}", lambda b=body, n=name: expect_sec(b, n))


def _eq(got, want) -> None:
    assert got == want, f"got {got}, expected {want}"


# ==============================================================================
# 4. OpenType CFF v1 + GSUB 2/3/5/6
# ==============================================================================

def _sfnt_pack(tables: dict[bytes, bytes], sfnt_version: int = 0x00010000) -> bytes:
    tags = sorted(tables.keys())
    nt = len(tags)
    sr = 1
    es = 0
    while sr * 2 <= nt:
        sr *= 2
        es += 1
    sr *= 16
    rs = nt * 16 - sr
    header = struct.pack(">IHHHH", sfnt_version, nt, sr, es, rs)
    off = 12 + nt * 16
    directory = bytearray()
    bodies = bytearray()
    for t in tags:
        body = tables[t]
        directory += t + struct.pack(">III", 0, off, len(body))
        bodies += body
        pad = (4 - (len(body) % 4)) % 4
        bodies += b"\x00" * pad
        off += len(body) + pad
    return header + bytes(directory) + bytes(bodies)


def _cff_index(items: list[bytes]) -> bytes:
    if not items:
        return be16(0)
    offsets = [1]
    for it in items:
        offsets.append(offsets[-1] + len(it))
    total = offsets[-1]
    if total <= 0xFF:
        osz = 1
        enc = bytes(offsets)
    elif total <= 0xFFFF:
        osz = 2
        enc = b"".join(be16(o) for o in offsets)
    else:
        osz = 4
        enc = b"".join(be32(o) for o in offsets)
    return be16(len(items)) + bytes([osz]) + enc + b"".join(items)


def _cff_int(v: int) -> bytes:
    if -107 <= v <= 107:
        return bytes([v + 139])
    if 108 <= v <= 1131:
        x = v - 108
        return bytes([247 + (x >> 8), x & 0xFF])
    if -1131 <= v <= -108:
        x = -v - 108
        return bytes([251 + (x >> 8), x & 0xFF])
    if -32768 <= v <= 32767:
        return bytes([28]) + struct.pack(">h", v)
    return bytes([29]) + struct.pack(">i", v)


def _build_otf_cff(
    charstrings: list[bytes],
    gsubrs: list[bytes] | None = None,
    lsubrs: list[bytes] | None = None,
    cff_override: bytes | None = None,
) -> bytes:
    if gsubrs is None:
        gsubrs = []
    if lsubrs is None:
        lsubrs = []
    if cff_override is not None:
        cff = cff_override
    else:
        hdr = bytes([1, 0, 4, 2])
        name_idx = _cff_index([b"RevFont"])
        str_idx = _cff_index([])
        gs_idx = _cff_index(gsubrs)
        cs_idx = _cff_index(charstrings)
        ls_idx = _cff_index(lsubrs) if lsubrs else b""
        # Private DICT: if lsubrs present, point Subrs (op 19) to right after Private DICT.
        pdict = b""
        if lsubrs:
            pdict = bytes([28]) + struct.pack(">h", 4) + bytes([19])
        # Compute offsets iteratively (fixed 5-byte int encoding for stable offsets).
        def enc32(x: int) -> bytes:
            return bytes([29]) + struct.pack(">i", x)
        top_size = 5 + 1 + 5 + 5 + 1  # charstrings(op 17) + private(op 18)
        top_placeholder = _cff_index([b"\x00" * top_size])
        base = len(hdr) + len(name_idx) + len(top_placeholder) + len(str_idx) + len(gs_idx)
        cs_off = base
        priv_off = cs_off + len(cs_idx)
        priv_size = len(pdict)
        top_dict = enc32(cs_off) + bytes([17]) + enc32(priv_size) + enc32(priv_off) + bytes([18])
        assert len(top_dict) == top_size
        cff = hdr + name_idx + _cff_index([top_dict]) + str_idx + gs_idx + cs_idx + pdict + ls_idx

    n = len(charstrings)
    head = bytearray(54)
    struct.pack_into(">I", head, 0, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    maxp = struct.pack(">IH", 0x00005000, n)
    hhea = bytearray(36)
    struct.pack_into(">I", hhea, 0, 0x00010000)
    struct.pack_into(">H", hhea, 34, n)
    hmtx = b"".join(struct.pack(">Hh", 500, 0) for _ in range(n))
    # Minimal cmap format 4 mapping 'A' (65) -> gid 1 if n>1.
    cmap = _build_cmap4({65: 1} if n > 1 else {})
    return _sfnt_pack({
        b"CFF ": cff,
        b"head": bytes(head),
        b"maxp": maxp,
        b"hhea": bytes(hhea),
        b"hmtx": hmtx,
        b"cmap": cmap,
    }, sfnt_version=0x4F54544F)


def _build_cmap4(mapping: dict[int, int]) -> bytes:
    items = sorted(mapping.items())
    end_codes = [cp for cp, _ in items] + [0xFFFF]
    start_codes = [cp for cp, _ in items] + [0xFFFF]
    id_deltas = [(gid - cp) & 0xFFFF for cp, gid in items] + [1]
    id_range = [0] * len(end_codes)
    seg_count = len(end_codes)
    sub = struct.pack(">HHHHHHH", 4, 16 + seg_count * 8, 0, seg_count * 2, 0, 0, 0)
    sub += b"".join(be16(x) for x in end_codes)
    sub += be16(0)
    sub += b"".join(be16(x) for x in start_codes)
    sub += b"".join(be16(x) for x in id_deltas)
    sub += b"".join(be16(x) for x in id_range)
    return struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + sub


def _cov1(gids: list[int]) -> bytes:
    return struct.pack(">HH", 1, len(gids)) + b"".join(be16(g) for g in sorted(gids))


def _build_gsub_font(lookups: list[tuple[int, bytes]], features: list[tuple[bytes, list[int]]], num_glyphs: int = 32, mapping: dict[int, int] | None = None) -> bytes:
    if mapping is None:
        mapping = {ord("A"): 1, ord("B"): 2, ord("C"): 3, ord("D"): 4}
    # ScriptList -> DFLT -> default LangSys -> all features
    lang = struct.pack(">HHH", 0, 0xFFFF, len(features)) + b"".join(be16(i) for i in range(len(features)))
    script = struct.pack(">HH", 4, 0) + lang
    script_list = struct.pack(">H", 1) + b"DFLT" + be16(8) + script

    # FeatureList
    feat_off = 2 + len(features) * 6
    feat_recs = bytearray()
    feat_bodies = bytearray()
    for tag, lidxs in features:
        feat_recs += tag + be16(feat_off + len(feat_bodies))
        feat_bodies += struct.pack(">HH", 0, len(lidxs)) + b"".join(be16(li) for li in lidxs)
    feature_list = be16(len(features)) + bytes(feat_recs) + bytes(feat_bodies)

    # LookupList
    lk_off = 2 + len(lookups) * 2
    lk_recs = bytearray()
    lk_bodies = bytearray()
    for ltype, subtable in lookups:
        lk_recs += be16(lk_off + len(lk_bodies))
        lk_body = struct.pack(">HHH", ltype, 0, 1) + be16(8) + subtable
        lk_bodies += lk_body
    lookup_list = be16(len(lookups)) + bytes(lk_recs) + bytes(lk_bodies)

    sl_off = 10
    fl_off = sl_off + len(script_list)
    ll_off = fl_off + len(feature_list)
    gsub = struct.pack(">HHHHH", 1, 0, sl_off, fl_off, ll_off) + script_list + feature_list + lookup_list

    head = bytearray(54)
    struct.pack_into(">I", head, 0, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    maxp = struct.pack(">IH", 0x00010000, num_glyphs)
    hhea = bytearray(36)
    struct.pack_into(">I", hhea, 0, 0x00010000)
    struct.pack_into(">H", hhea, 34, num_glyphs)
    hmtx = b"".join(struct.pack(">Hh", 500, 0) for _ in range(num_glyphs))
    loca = b"".join(be16(0) for _ in range(num_glyphs + 1))
    return _sfnt_pack({
        b"GSUB": gsub,
        b"head": bytes(head),
        b"maxp": maxp,
        b"hhea": bytes(hhea),
        b"hmtx": hmtx,
        b"cmap": _build_cmap4(mapping),
        b"loca": loca,
        b"glyf": b"",
    })


def _sub_multiple(g: int, seq: list[int]) -> bytes:
    cov_off = 8
    seq_off = cov_off + 6
    return struct.pack(">HHHH", 1, cov_off, 1, seq_off) + _cov1([g]) + struct.pack(">H", len(seq)) + b"".join(be16(x) for x in seq)


def _sub_alternate(g: int, alts: list[int]) -> bytes:
    cov_off = 8
    set_off = cov_off + 6
    return struct.pack(">HHHH", 1, cov_off, 1, set_off) + _cov1([g]) + struct.pack(">H", len(alts)) + b"".join(be16(x) for x in alts)


def _sub_single2(src: int, dst: int) -> bytes:
    return struct.pack(">HHHH", 2, 8, 1, dst) + _cov1([src])


def _sub_liga(first: int, rest: list[int], out_gid: int) -> bytes:
    cov_off = 8
    set_off = cov_off + 6
    lig_off = 4
    cov = _cov1([first])
    lig = struct.pack(">HH", out_gid, 1 + len(rest)) + b"".join(be16(x) for x in rest)
    lig_set = struct.pack(">HH", 1, lig_off) + lig
    return struct.pack(">HHHH", 1, cov_off, 1, set_off) + cov + lig_set


def _sub_ctx5_fmt3(inputs: list[list[int]], records: list[tuple[int, int]]) -> bytes:
    header = struct.pack(">HHH", 3, len(inputs), len(records))
    rec_bytes = b"".join(struct.pack(">HH", si, li) for si, li in records)
    cov_pos = 6 + len(inputs) * 2 + len(rec_bytes)
    cov_offs = []
    covs = bytearray()
    for grp in inputs:
        cov_offs.append(cov_pos + len(covs))
        covs += _cov1(grp)
    return header + b"".join(be16(o) for o in cov_offs) + rec_bytes + bytes(covs)


def _sub_chain6_fmt3(back: list[list[int]], inp: list[list[int]], look: list[list[int]], records: list[tuple[int, int]]) -> bytes:
    base_len = 2 + 2 + len(back) * 2 + 2 + len(inp) * 2 + 2 + len(look) * 2 + 2 + len(records) * 4
    covs = bytearray()

    def add_covs(groups: list[list[int]]) -> list[int]:
        nonlocal covs
        offs = []
        for g in groups:
            offs.append(base_len + len(covs))
            covs += _cov1(g)
        return offs

    bo = add_covs(back)
    io = add_covs(inp)
    lo = add_covs(look)
    out = bytearray()
    out += be16(3)
    out += be16(len(back)) + b"".join(be16(o) for o in bo)
    out += be16(len(inp)) + b"".join(be16(o) for o in io)
    out += be16(len(look)) + b"".join(be16(o) for o in lo)
    out += be16(len(records)) + b"".join(struct.pack(">HH", si, li) for si, li in records)
    out += covs
    return bytes(out)


def _sub_ext7(ext_type: int, inner: bytes) -> bytes:
    return struct.pack(">HHI", 1, ext_type, 8) + inner


def test_cff_and_gsub(cli: str, root: Path, failures: list[str]) -> None:
    def check(label: str, fn) -> None:
        try:
            fn()
            print(f"  [PASS] font: {label}", flush=True)
        except Exception as exc:
            failures.append(f"font/{label}: {exc}")
            print(f"  [FAIL] font: {label}: {exc}", flush=True)

    f_path = root / "font.otf"

    # CFF empty glyph bbox
    def cff_empty():
        f_path.write_bytes(_build_otf_cff([bytes([14]), _cff_int(500) + bytes([14])]))
        r = run_cli(cli, root, ["font-glyph-box", f_path.name, "1"])
        assert r.returncode == 0, r.stderr
        assert r.stdout.strip() == b"OK contours=0 points=0 box=(0,0,0,0)", r.stdout
    check("CFF empty glyph bbox", cff_empty)

    # CFF cubic extrema strictly inside (0,1): (0,0) -> (0,100) -> (100,100) -> (100,0) -> max y = 75 exact!
    def cff_cubic_extrema():
        cs = (
            _cff_int(0) + _cff_int(0) + bytes([21])  # rmoveto(0,0)
            + _cff_int(0) + _cff_int(100) + _cff_int(100) + _cff_int(0) + _cff_int(0) + _cff_int(-100) + bytes([8])  # rrcurveto
            + bytes([14])
        )
        f_path.write_bytes(_build_otf_cff([bytes([14]), cs]))
        r = run_cli(cli, root, ["font-glyph-box", f_path.name, "1"])
        assert r.returncode == 0, r.stderr
        assert b"box=(0,0,100,75)" in r.stdout, r.stdout
    check("CFF exact cubic extrema (0,0,100,75)", cff_cubic_extrema)

    # CFF coord > i16::MAX (40000) should NOT silently wrap to -25536!
    def cff_i16_overflow():
        cs = (
            _cff_int(20000) + _cff_int(0) + bytes([21])
            + _cff_int(20000) + _cff_int(0) + bytes([21])
            + bytes([14])
        )
        f_path.write_bytes(_build_otf_cff([bytes([14]), cs]))
        r = run_cli(cli, root, ["font-glyph-box", f_path.name, "1"])
        # Must either fail cleanly (IntegerOverflow) or represent >= 40000 without silent wrap to negative!
        if r.returncode == 0:
            assert b"box=(20000,0,-25536,0)" not in r.stdout, f"silent i16 wrap in read_glyph_outline: {r.stdout!r}"
            assert b"box=(20000,0,40000,0)" in r.stdout, f"unexpected bbox: {r.stdout!r}"
        else:
            assert r.returncode == 1, r
    check("CFF coordinate 40000 does not silently wrap to i16 (-25536)", cff_i16_overflow)

    # CFF recursive global subr bomb
    def cff_gsubr_bomb():
        gsubr0 = _cff_int(-107) + bytes([29]) + bytes([11])  # callgsubr(0)
        cs = _cff_int(-107) + bytes([29]) + bytes([14])
        f_path.write_bytes(_build_otf_cff([bytes([14]), cs], gsubrs=[gsubr0]))
        expect_err(cli, root, ["font-glyph-box", f_path.name, "1"], "DepthExceeded", "gsubr recursion")
    check("CFF recursive gsubr bomb -> DepthExceeded", cff_gsubr_bomb)

    # CFF recursive local subr bomb (mutual recursion 0 <-> 1)
    def cff_lsubr_bomb():
        ls0 = _cff_int(-106) + bytes([10]) + bytes([11])  # callsubr(1)
        ls1 = _cff_int(-107) + bytes([10]) + bytes([11])  # callsubr(0)
        cs = _cff_int(-107) + bytes([10]) + bytes([14])
        f_path.write_bytes(_build_otf_cff([bytes([14]), cs], lsubrs=[ls0, ls1]))
        expect_err(cli, root, ["font-glyph-box", f_path.name, "1"], "DepthExceeded", "lsubr mutual recursion")
    check("CFF mutual recursive lsubr bomb -> DepthExceeded", cff_lsubr_bomb)

    # CFF binary fanout step-budget bomb (depth 18, 2^18 > 65536 steps)
    def cff_fanout_bomb():
        gsubrs = []
        for i in range(17):
            nxt = (i + 1) - 107
            gsubrs.append(_cff_int(nxt) + bytes([29]) + _cff_int(nxt) + bytes([29]) + bytes([11]))
        gsubrs.append(_cff_int(1) + bytes([22]) + bytes([11]))
        cs = _cff_int(-107) + bytes([29]) + bytes([14])
        f_path.write_bytes(_build_otf_cff([bytes([14]), cs], gsubrs=gsubrs))
        expect_err(cli, root, ["font-glyph-box", f_path.name, "1"], "LimitExceeded", "fanout bomb")
    check("CFF binary fanout step-budget bomb -> LimitExceeded", cff_fanout_bomb)

    # CFF stack underflow & overflow & malformed headers
    def cff_stack_underflow():
        f_path.write_bytes(_build_otf_cff([bytes([14]), bytes([10, 14])]))
        expect_err(cli, root, ["font-glyph-box", f_path.name, "1"], "InvalidData", "callsubr underflow")
        f_path.write_bytes(_build_otf_cff([bytes([14]), bytes([21, 14])]))
        expect_err(cli, root, ["font-glyph-box", f_path.name, "1"], "InvalidData", "rmoveto underflow")
    check("CFF stack underflow rejected", cff_stack_underflow)

    def cff_stack_overflow():
        cs = _cff_int(1) * 49 + bytes([14])
        f_path.write_bytes(_build_otf_cff([bytes([14]), cs]))
        expect_err(cli, root, ["font-glyph-box", f_path.name, "1"], None, "stack overflow")
    check("CFF stack overflow (49 operands) rejected", cff_stack_overflow)

    def cff_malformed():
        for label, bad in [
            ("v2", bytes([2, 0, 5, 2, 0])),
            ("hdr_size=2", bytes([1, 0, 2, 2])),
            ("off_size=5", bytes([1, 0, 4, 5])),
            ("bad_index_off0", bytes([1, 0, 4, 1, 0, 1, 1, 0, 2, 65])),
        ]:
            f_path.write_bytes(_build_otf_cff([bytes([14])], cff_override=bad))
            expect_err(cli, root, ["font-glyph-box", f_path.name, "0"], None, label)
    check("CFF malformed headers/INDEX rejected", cff_malformed)

    # GSUB Type 2 normal + capacity boundary
    def gsub2_capacity():
        # Lookup 0: MultipleSubst A(1) -> [10, 11, 12, 13] (4x expansion).
        f_path.write_bytes(_build_gsub_font([(2, _sub_multiple(1, [10, 11, 12, 13]))], [(b"liga", [0])]))
        r = run_cli(cli, root, ["font-layout", f_path.name, "A"])
        assert r.returncode == 0 and b"count=4 10:" in r.stdout, r.stdout
        # With max_output_bytes=96 -> capacity = 96/32 = 3; expanding 1 -> 4 MUST fail with LimitExceeded.
        expect_err(cli, root, ["font-layout", f_path.name, "A", "96"], "LimitExceeded", "gsub2 capacity")
    check("GSUB Type 2 expansion & capacity boundary", gsub2_capacity)

    # GSUB Type 3 normal + empty alternate set
    def gsub3():
        f_path.write_bytes(_build_gsub_font([(3, _sub_alternate(1, [15, 16]))], [(b"liga", [0])]))
        r = run_cli(cli, root, ["font-layout", f_path.name, "A"])
        assert r.returncode == 0 and b"count=1 15:" in r.stdout, r.stdout
        # Empty alternate set: AlternateCount = 0
        f_path.write_bytes(_build_gsub_font([(3, _sub_alternate(1, []))], [(b"liga", [0])]))
        expect_err(cli, root, ["font-layout", f_path.name, "A"], "InvalidData", "empty alt set")
    check("GSUB Type 3 alternate & empty set rejected", gsub3)

    # GSUB Type 5/6 backtrack/lookahead boundaries
    def gsub56_bounds():
        # Lookup 0: single 1 -> 10; Lookup 1: chain6 back=[2] inp=[1] look=[3] -> (0, 0)
        f_path.write_bytes(_build_gsub_font(
            [(1, _sub_single2(1, 10)), (6, _sub_chain6_fmt3([[2]], [[1]], [[3]], [(0, 0)]))],
            [(b"liga", [1])],
        ))
        r0 = run_cli(cli, root, ["font-layout", f_path.name, "A"])
        assert r0.returncode == 0 and b" 1:" in r0.stdout, r0.stdout  # no match at pos=0 or missing lookahead
        r1 = run_cli(cli, root, ["font-layout", f_path.name, "BAC"])
        assert r1.returncode == 0 and b" 10:" in r1.stdout, r1.stdout
        r2 = run_cli(cli, root, ["font-layout", f_path.name, "BA"])
        assert r2.returncode == 0 and b" 1:" in r2.stdout, r2.stdout
        r3 = run_cli(cli, root, ["font-layout", f_path.name, "AC"])
        assert r3.returncode == 0 and b" 1:" in r3.stdout, r3.stdout
    check("GSUB Type 6 backtrack/lookahead boundaries", gsub56_bounds)

    # GSUB Type 5 direct recursive child rejected
    def gsub5_direct_rec():
        f_path.write_bytes(_build_gsub_font(
            [(5, _sub_ctx5_fmt3([[1]], [(0, 0)]))],
            [(b"liga", [0])],
        ))
        expect_err(cli, root, ["font-layout", f_path.name, "A"], "UnsupportedFeature", "direct recursive ctx5")
    check("GSUB Type 5 direct recursive child rejected", gsub5_direct_rec)

    # GSUB Type 5 recursive child wrapped in Extension Type 7 (7 -> 5).
    def gsub5_ext7_rec():
        f_path.write_bytes(_build_gsub_font(
            [
                (5, _sub_ctx5_fmt3([[1]], [(0, 1)])),
                (7, _sub_ext7(5, _sub_ctx5_fmt3([[1]], [(0, 0)]))),
            ],
            [(b"liga", [0])],
        ))
        expect_err(cli, root, ["font-layout", f_path.name, "A"], "UnsupportedFeature", "ext7-wrapped recursive ctx5")
    check("GSUB Type 5 recursive child via Extension 7 rejected", gsub5_ext7_rec)

    # font-gsub (apply_gsub_single, only=1) with Extension Type 7 wrapping Type 2 / Type 6.
    def raw_gsub_single_ext7_leak():
        f_path.write_bytes(_build_gsub_font(
            [
                (2, _sub_multiple(1, [10, 11])),
                (7, _sub_ext7(5, _sub_ctx5_fmt3([[1]], [(0, 0)]))),
            ],
            [(b"liga", [1])],
        ))
        r = run_cli(cli, root, ["font-gsub", f_path.name, "1"])
        assert r.returncode == 0, r.stderr
        assert r.stdout.strip() == b"OK 1", (
            f"apply_gsub_single leaked non-single substitution via Ext-7 wrapping Type 5 -> Type 2: {r.stdout!r}"
        )
    check("apply_gsub_single does not execute Ext-7 contextual Type 2", raw_gsub_single_ext7_leak)

    # GSUB Type 5 with ligature (2->1) followed by record at seq_idx=2 (negative shift check).
    def gsub5_liga_then_record():
        # Input: [A(1), B(2), C(3)] -> record0: liga(1,2)->20 at seq_idx=0; record1: single(3)->30 at seq_idx=2 (now at index 1!)
        # In OpenType spec, SubstLookupRecord sequenceIndex is relative to current sequence, OR if author treated it as original index + shift,
        # shift must be -1 (not saturating at 0)! Either way, output for "ABC" with seq_idx=1 or 2 should be tested.
        # Specifically test "ABCD" with record0 at seq_idx=0 ligating (1,2)->20 and record1 at seq_idx=1 replacing C(3)->30:
        # After record0, gids = [20, 3, 4], pos=0, input_len=3, shift=-1, so after ctx match pos MUST advance to 0+3-1 = 2 (glyph 4),
        # NOT 0+3+0 = 3 (skipping glyph 4)!
        f_path.write_bytes(_build_gsub_font(
            [
                (4, _sub_liga(1, [2], 20)),
                (1, _sub_single2(4, 40)),
                (5, _sub_ctx5_fmt3([[1], [2], [3]], [(0, 0)])),
            ],
            [(b"liga", [2, 1])],
        ))
        # Lookup 2 (ctx5) matches A(1)B(2)C(3), ligates A+B->20 -> stream is [20, 3, 4].
        # If shift saturates at 0 instead of -1, Lookup 2 advances pos to 3 (past D(4)), skipping? Wait: lookup 1 runs in separate pass.
        # To observe ctx5 advancing past D(4) inside the same lookup 2 pass, put D(4) right after C(3) and match [1,2,3] -> [20,3] AND [4]->[40] in same lookup!
        # Better: two subtables in one lookup, or repeated [A,B,C,A,B,C]: if shift saturates at 0, second ABC starts at idx 2 (C) instead of idx 2 (A) -- wait: [20, 3, 1, 2, 3] has second '1' at index 2!
        # With shift=0, pos becomes 0 + 3 + 0 = 3 (points to '2', SKIPPING '1' at index 2!) so second ABC is NOT ligated!
        f_path.write_bytes(_build_gsub_font(
            [
                (4, _sub_liga(1, [2], 20)),
                (5, _sub_ctx5_fmt3([[1], [2], [3]], [(0, 0)])),
            ],
            [(b"liga", [1])],
        ))
        r = run_cli(cli, root, ["font-layout", f_path.name, "ABCABC"])
        assert r.returncode == 0, r.stderr
        gids = [tok.split(":")[0] for tok in r.stdout.decode().split()[2:]]
        assert gids == ["20", "3", "20", "3"], (
            f"GSUB ctx5 shift saturated at 0 after 2->1 ligature, skipping second ABC: got {gids}"
        )
    check("GSUB Type 5 ligature (2->1) followed immediately by second match", gsub5_liga_then_record)


# ==============================================================================
# 5. AVIF @cpu_gpu edge dimensions & range parity
# ==============================================================================

def test_avif_gpu(cli: str, root: Path, failures: list[str]) -> None:
    def check(label: str, fn) -> None:
        try:
            fn()
            print(f"  [PASS] avif: {label}", flush=True)
        except Exception as exc:
            failures.append(f"avif/{label}: {exc}")
            print(f"  [FAIL] avif: {label}: {exc}", flush=True)

    cpu_raw = root / "avif_cpu.rgba"
    gpu_raw = root / "avif_gpu.rgba"

    # Encode edge dimensions via Pillow AVIF (supports 1x1, odd sizes) and libsvtav1 (range/matrix/10-bit).
    pillow_cases = [
        ("pillow_1x1", 1, 1),
        ("pillow_3x5", 3, 5),
        ("pillow_7x1", 7, 1),
        ("pillow_1x7", 1, 7),
    ]
    for name, w, h in pillow_cases:
        def run_pil(name=name, w=w, h=h):
            avif_f = root / f"{name}.avif"
            im = Image.new("RGB", (w, h))
            for y in range(h):
                for x in range(w):
                    im.putpixel((x, y), ((x * 53 + 20) % 256, (y * 71 + 40) % 256, ((x + y) * 97 + 10) % 256))
            im.save(avif_f, format="AVIF")
            r_cpu = run_cli(cli, root, ["avif-decode", avif_f.name, cpu_raw.name])
            r_gpu = run_cli(cli, root, ["avif-decode-gpu", avif_f.name, gpu_raw.name])
            assert r_cpu.returncode == 0, (name, r_cpu.stderr)
            assert r_gpu.returncode == 0, (name, r_gpu.stderr)
            b_cpu = cpu_raw.read_bytes()
            b_gpu = gpu_raw.read_bytes()
            assert len(b_cpu) == w * h * 4 and len(b_gpu) == w * h * 4
            max_diff = max(abs(a - b) for a, b in zip(b_cpu, b_gpu))
            assert max_diff <= 1, f"{name}: CPU vs GPU max_diff={max_diff} > 1"
            # Note: Pillow/ffmpeg use bilinear chroma upsampling on sharp 4:2:0 edges whereas Slime uses
            # nearest-neighbor, so only check 1x1 (single chroma sample) strictly against ffmpeg here.
            if w == 1 and h == 1:
                ref = ffmpeg("-i", str(avif_f), "-pix_fmt", "rgba", "-f", "rawvideo", "-")
                ff_diff = max(abs(a - b) for a, b in zip(b_gpu, ref))
                assert ff_diff <= 4, f"{name}: GPU vs ffmpeg max_diff={ff_diff} > 4"
        check(name, run_pil)

    cases = [
        ("17x19_bt601_tv", 17, 19, "bt470bg", "tv", "yuv420p"),
        ("17x19_bt709_tv", 17, 19, "bt709", "tv", "yuv420p"),
        ("17x19_bt2020_tv", 17, 19, "bt2020nc", "tv", "yuv420p"),
        ("16x16_bt601_solid_tv", 16, 16, "bt470bg", "tv", "yuv420p"),
        ("16x16_bt709_solid_tv", 16, 16, "bt709", "tv", "yuv420p"),
        ("16x16_bt2020_solid_tv", 16, 16, "bt2020nc", "tv", "yuv420p"),
        ("16x16_bt709_pc", 16, 16, "bt709", "pc", "yuv420p"),
        ("16x16_bt601_pc", 16, 16, "bt470bg", "pc", "yuv420p"),
        ("16x16_bt2020_pc", 16, 16, "bt2020nc", "pc", "yuv420p"),
        ("16x16_bt709_10bit", 16, 16, "bt709", "tv", "yuv420p10le"),
    ]
    for name, w, h, cs, rng, pix in cases:
        def run_case(name=name, w=w, h=h, cs=cs, rng=rng, pix=pix):
            avif_f = root / f"{name}.avif"
            src = f"color=c=0x3399cc:size={w}x{h}" if "solid" in name else f"testsrc=size={w}x{h}"
            mat = "bt601" if cs in ("bt470bg", "smpte170m") else ("bt709" if cs == "bt709" else "bt2020")
            ffmpeg(
                "-f", "lavfi", "-i", src,
                "-frames:v", "1",
                "-vf", f"scale=in_color_matrix=bt601:out_color_matrix={mat}:out_range={rng}",
                "-pix_fmt", pix,
                "-c:v", "libsvtav1",
                "-color_range", rng, "-colorspace", cs,
                "-f", "avif", str(avif_f),
            )
            r_cpu = run_cli(cli, root, ["avif-decode", avif_f.name, cpu_raw.name])
            r_gpu = run_cli(cli, root, ["avif-decode-gpu", avif_f.name, gpu_raw.name])
            assert r_cpu.returncode == 0, (name, r_cpu.stderr)
            assert r_gpu.returncode == 0, (name, r_gpu.stderr)
            b_cpu = cpu_raw.read_bytes()
            b_gpu = gpu_raw.read_bytes()
            assert len(b_cpu) == w * h * 4 and len(b_gpu) == w * h * 4
            max_diff = max(abs(a - b) for a, b in zip(b_cpu, b_gpu))
            if rng == "pc" or "10bit" in name:
                assert b_cpu == b_gpu, f"{name}: expected byte-exact fallback, got max_diff={max_diff}"
            else:
                assert max_diff <= 1, f"{name}: CPU vs GPU max_diff={max_diff} > 1"
                if "solid" in name:
                    ref = ffmpeg("-i", str(avif_f), "-pix_fmt", "rgba", "-f", "rawvideo", "-")
                    ff_diff = max(abs(a - b) for a, b in zip(b_gpu, ref))
                    assert ff_diff <= 4, f"{name}: GPU vs ffmpeg max_diff={ff_diff} > 4"
        check(name, run_case)


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit(f"usage: {sys.argv[0]} /path/to/media_cli")
    cli = str(Path(sys.argv[1]).resolve())
    failures: list[str] = []
    with tempfile.TemporaryDirectory(prefix="rev_helium_d09_") as tmp:
        root = Path(tmp)
        print("=== 1. MP4 multi-stsd ===", flush=True)
        test_mp4_multi_stsd(cli, root, failures)
        print("=== 2. Ogg/Opus serial filter ===", flush=True)
        test_opus_serial(cli, root, failures)
        print("=== 3. SVG CSS3 cascade & XSS ===", flush=True)
        test_svg_cascade(cli, root, failures)
        print("=== 4. OpenType CFF v1 + GSUB 2/3/5/6 ===", flush=True)
        test_cff_and_gsub(cli, root, failures)
        print("=== 5. AVIF @cpu_gpu ===", flush=True)
        test_avif_gpu(cli, root, failures)

    print(f"\n=== SUMMARY: {len(failures)} failure(s) ===", flush=True)
    for f in failures:
        print(f"  FAIL: {f}", flush=True)
    if failures:
        sys.exit(1)


if __name__ == "__main__":
    main()
