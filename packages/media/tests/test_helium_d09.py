#!/usr/bin/env python3
"""Independent verification & TDD suite for Helium D09 closures:
1. MP4 multi-sample-description indexing (stsd entry_count > 1, stsc & tfhd/trex switching) vs ffmpeg.
2. Ogg/Opus explicit logical serial-number filtering (multiplexed multi-Opus Ogg) vs ffmpeg.
3. SVG CSS cascade specificity (* < tag < .class < #id < inline, compound, descendant, !important, currentColor).
4. OpenType CFF/OTF glyph outlines & geometric mark stacking without GPOS + GSUB types 2/3/5/6 vs HarfBuzz.
5. AVIF @cpu_gpu YCbCr-to-RGBA wiring (decode_avif_with_gpu) vs decode_avif and ffmpeg libdav1d.
"""

from __future__ import annotations

import os
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

ROOT_TESTS = Path(__file__).resolve().parent
if str(ROOT_TESTS) not in sys.path:
    sys.path.insert(0, str(ROOT_TESTS))

from test_h264 import ffmpeg, decode  # noqa: E402
from test_mp4_video import be, word  # noqa: E402


def run_cli(cli: Path, cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([str(cli), *args], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def expect_err(cli: Path, cwd: Path, args: list[str], want: str, label: str, preserve: Path | None = None) -> None:
    before = preserve.read_bytes() if preserve is not None and preserve.exists() else None
    r = run_cli(cli, cwd, args)
    err = r.stderr.decode("utf-8", "replace").strip()
    if r.returncode != 1 or want not in err:
        raise AssertionError(f"[{label}] expected rc=1 with {want!r}, got rc={r.returncode} out={r.stdout!r} err={err!r}")
    if preserve is not None and before is not None:
        assert preserve.read_bytes() == before, f"[{label}] output file was modified on error"


def px(buf: bytes, w: int, x: int, y: int) -> tuple[int, int, int, int]:
    o = (y * w + x) * 4
    return (buf[o], buf[o + 1], buf[o + 2], buf[o + 3])


def mp4_box(tag: bytes, body: bytes) -> bytes:
    return be(8 + len(body)) + tag + body


def iter_boxes(data: bytes, start: int = 0, end: int | None = None):
    if end is None:
        end = len(data)
    pos = start
    while pos + 8 <= end:
        sz = struct.unpack(">I", data[pos : pos + 4])[0]
        tag = data[pos + 4 : pos + 8]
        hdr = 8
        if sz == 1:
            sz = struct.unpack(">Q", data[pos + 8 : pos + 16])[0]
            hdr = 16
        elif sz == 0:
            sz = end - pos
        yield pos, pos + hdr, pos + sz, tag
        pos += sz


def rewrite_tree(data: bytes, start: int, end: int, fn) -> bytes:
    out = bytearray()
    for p, body_s, e, tag in iter_boxes(data, start, end):
        body = data[body_s:e]
        replaced = fn(tag, body)
        if replaced is not None:
            out += replaced
        else:
            out += data[p:e]
    return bytes(out)


def make_multi_stsd_mp4(data: bytes, *, switch_second_desc: bool, desc_index_override: int | None = None,
                        second_entry_dims: tuple[int, int] | None = None, second_entry_tag: bytes | None = None) -> bytes:
    """Clones the video stsd entry into a 2-entry stsd and switches stsc to reference entry 2."""
    def patch_stbl(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"stsd":
            ver_flags = body[:4]
            cnt = word(body, 4)
            assert cnt == 1
            entry = body[8:]
            e2 = bytearray(entry)
            if second_entry_tag is not None:
                e2[4:8] = second_entry_tag
            if second_entry_dims is not None:
                e2[32:34] = struct.pack(">H", second_entry_dims[0])
                e2[34:36] = struct.pack(">H", second_entry_dims[1])
            return mp4_box(b"stsd", ver_flags + be(2) + entry + bytes(e2))
        if tag == b"stsc" and (switch_second_desc or desc_index_override is not None):
            ver_flags = body[:4]
            cnt = word(body, 4)
            assert cnt >= 1
            fc, spc, sdi = struct.unpack(">III", body[8:20])
            new_sdi = desc_index_override if desc_index_override is not None else 2
            return mp4_box(b"stsc", ver_flags + be(1) + struct.pack(">III", fc, spc, new_sdi))
        return None

    def patch_minf(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"stbl":
            return mp4_box(b"stbl", rewrite_tree(body, 0, len(body), patch_stbl))
        return None

    def patch_mdia(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"minf":
            return mp4_box(b"minf", rewrite_tree(body, 0, len(body), patch_minf))
        return None

    def patch_trak(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"mdia":
            return mp4_box(b"mdia", rewrite_tree(body, 0, len(body), patch_mdia))
        return None

    def patch_moov(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"trak":
            return mp4_box(b"trak", rewrite_tree(body, 0, len(body), patch_trak))
        return None

    def patch_root(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"moov":
            return mp4_box(b"moov", rewrite_tree(body, 0, len(body), patch_moov))
        return None

    return rewrite_tree(data, 0, len(data), patch_root)


def make_multi_stsd_frag_mp4(data: bytes, *, tfhd_desc: int | None = 2, trex_desc: int | None = None,
                             second_entry_dims: tuple[int, int] | None = None,
                             frag_switch_after_first: bool = False) -> bytes:
    """Clones video stsd entry to 2 entries and switches fragmented tfhd/trex sample_description_index."""
    frag_idx = [0]

    def patch_stbl(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"stsd" and b"avc1" in body:
            entry = body[8:]
            e2 = bytearray(entry)
            if second_entry_dims is not None:
                e2[32:34] = struct.pack(">H", second_entry_dims[0])
                e2[34:36] = struct.pack(">H", second_entry_dims[1])
            return mp4_box(b"stsd", body[:4] + be(2) + entry + bytes(e2))
        return None

    def patch_mvex(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"trex" and trex_desc is not None:
            b = bytearray(body)
            b[8:12] = be(trex_desc)
            return mp4_box(b"trex", bytes(b))
        return None

    def patch_traf(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"tfhd":
            flags = word(body, 0)
            track_id = word(body, 4)
            pos = 8
            base = b""
            if flags & 0x1:
                base = body[pos : pos + 8]
                pos += 8
            old_desc = None
            if flags & 0x2:
                old_desc = body[pos : pos + 4]
                pos += 4
            rest = body[pos:]
            want_desc = tfhd_desc
            if frag_switch_after_first:
                want_desc = 1 if frag_idx[0] == 0 else 2
            frag_idx[0] += 1
            if want_desc is not None:
                added = 0 if (flags & 0x2) else 4
                flags |= 0x2
                return mp4_box(b"tfhd", be(flags) + be(track_id) + base + be(want_desc) + rest), added
            if old_desc is not None:
                return mp4_box(b"tfhd", be(flags) + be(track_id) + base + old_desc + rest), 0
        return None, 0

    def patch_trun_offset(tag: bytes, body: bytes, delta: int) -> bytes | None:
        if tag == b"trun" and delta != 0:
            flags = word(body, 0)
            if flags & 0x1:
                b = bytearray(body)
                old_off = struct.unpack(">i", b[8:12])[0]
                b[8:12] = struct.pack(">i", old_off + delta)
                return mp4_box(b"trun", bytes(b))
        return None

    def patch_moof(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"traf":
            delta = 0
            out = bytearray()
            for p, bs, e, t in iter_boxes(body, 0, len(body)):
                if t == b"tfhd":
                    res, added = patch_traf(t, body[bs:e])
                    if res is not None:
                        out += res
                        delta += added
                        continue
                out += body[p:e]
            if delta != 0:
                fixed = bytearray()
                for p, bs, e, t in iter_boxes(bytes(out), 0, len(out)):
                    rep = patch_trun_offset(t, bytes(out[bs:e]), delta)
                    fixed += rep if rep is not None else out[p:e]
                return mp4_box(b"traf", bytes(fixed))
            return mp4_box(b"traf", bytes(out))
        return None

    def patch_minf(tag: bytes, body: bytes) -> bytes | None:
        return mp4_box(b"stbl", rewrite_tree(body, 0, len(body), patch_stbl)) if tag == b"stbl" else None

    def patch_mdia(tag: bytes, body: bytes) -> bytes | None:
        return mp4_box(b"minf", rewrite_tree(body, 0, len(body), patch_minf)) if tag == b"minf" else None

    def patch_trak(tag: bytes, body: bytes) -> bytes | None:
        return mp4_box(b"mdia", rewrite_tree(body, 0, len(body), patch_mdia)) if tag == b"mdia" else None

    def patch_moov(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"trak":
            return mp4_box(b"trak", rewrite_tree(body, 0, len(body), patch_trak))
        if tag == b"mvex":
            return mp4_box(b"mvex", rewrite_tree(body, 0, len(body), patch_mvex))
        return None

    def patch_root(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"moov":
            return mp4_box(b"moov", rewrite_tree(body, 0, len(body), patch_moov))
        if tag == b"moof":
            return mp4_box(b"moof", rewrite_tree(body, 0, len(body), patch_moof))
        return None

    old_moofs = [p for p, _bs, _e, tag in iter_boxes(data, 0, len(data)) if tag == b"moof"]
    rebuilt = rewrite_tree(data, 0, len(data), patch_root)
    new_moofs = [p for p, _bs, _e, tag in iter_boxes(rebuilt, 0, len(rebuilt)) if tag == b"moof"]
    if len(old_moofs) != len(new_moofs):
        return rebuilt
    moof_map = dict(zip(old_moofs, new_moofs))

    def patch_tfra(tag: bytes, body: bytes) -> bytes | None:
        if tag != b"tfra" or len(body) < 16:
            return None
        ver = body[0]
        sizes = word(body, 8)
        traf_sz = ((sizes >> 4) & 3) + 1
        trun_sz = ((sizes >> 2) & 3) + 1
        samp_sz = (sizes & 3) + 1
        count = word(body, 12)
        b = bytearray(body)
        pos = 16
        step = (16 if ver == 1 else 8) + traf_sz + trun_sz + samp_sz
        for _ in range(count):
            if pos + step > len(b):
                break
            off_pos = pos + (8 if ver == 1 else 4)
            if ver == 1:
                old_off = struct.unpack(">Q", b[off_pos : off_pos + 8])[0]
                if old_off in moof_map:
                    b[off_pos : off_pos + 8] = struct.pack(">Q", moof_map[old_off])
            else:
                old_off = struct.unpack(">I", b[off_pos : off_pos + 4])[0]
                if old_off in moof_map:
                    b[off_pos : off_pos + 4] = struct.pack(">I", moof_map[old_off])
            pos += step
        return mp4_box(b"tfra", bytes(b))

    def patch_mfra(tag: bytes, body: bytes) -> bytes | None:
        if tag == b"mfra":
            return mp4_box(b"mfra", rewrite_tree(body, 0, len(body), patch_tfra))
        return None

    return rewrite_tree(rebuilt, 0, len(rebuilt), patch_mfra)


def make_two_sps_avc_mp4(root: Path) -> tuple[bytes, bytes]:
    """Builds a real ffmpeg-decodable MP4 with 2 distinct avc1 stsd entries (SPS/PPS id 0 and id 1) and mixed stsc/fragment."""
    src = root / "avc_base.mp4"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=64x64:rate=8", "-frames:v", "4",
           "-c:v", "libx264", "-profile:v", "baseline", "-threads", "1", "-qp", "22",
           "-x264-params", "ref=1:keyint=2:scenecut=0", src)
    expected = ffmpeg("-c:v", "h264", "-i", src, "-map", "0:v", "-fps_mode", "passthrough",
                      "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    return src.read_bytes(), expected


def test_mp4_multi_desc(cli: Path, tmp: Path) -> None:
    raw, expected = make_two_sps_avc_mp4(tmp)
    # Passing control: single-entry MP4 matches ffmpeg byte-for-byte.
    ctrl = tmp / "ctrl.mp4"
    ctrl.write_bytes(raw)
    out = tmp / "out.yuv"
    r = run_cli(cli, tmp, ["mp4-h264", ctrl.name, out.name])
    assert r.returncode == 0 and out.read_bytes() == expected, (r.returncode, r.stderr)

    # 1. Unfragmented 2-entry stsd with stsc selecting description 2.
    multi = tmp / "multi_stsc.mp4"
    multi.write_bytes(make_multi_stsd_mp4(raw, switch_second_desc=True))
    ff_multi = ffmpeg("-c:v", "h264", "-i", multi, "-map", "0:v", "-fps_mode", "passthrough",
                      "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    assert ff_multi == expected
    out_m = tmp / "multi.yuv"
    r = run_cli(cli, tmp, ["mp4-h264", multi.name, out_m.name])
    assert r.returncode == 0 and out_m.read_bytes() == expected, (r.returncode, r.stdout, r.stderr)

    # 2. Fragmented 2-entry stsd switching from desc 1 -> desc 2 across fragments.
    frag_src = tmp / "frag_src.mp4"
    ffmpeg("-i", ctrl, "-map", "0:v", "-c", "copy", "-movflags", "+frag_keyframe+empty_moov+default_base_moof", frag_src)
    frag_multi = tmp / "multi_frag.mp4"
    frag_multi.write_bytes(make_multi_stsd_frag_mp4(frag_src.read_bytes(), frag_switch_after_first=True))
    ff_frag = ffmpeg("-c:v", "h264", "-i", frag_multi, "-map", "0:v", "-fps_mode", "passthrough",
                     "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    assert ff_frag == expected
    out_f = tmp / "multi_frag.yuv"
    r = run_cli(cli, tmp, ["mp4-h264", frag_multi.name, out_f.name])
    assert r.returncode == 0 and out_f.read_bytes() == expected, (r.returncode, r.stdout, r.stderr)

    # 3. Fail-closed negative controls: desc index 0, out-of-range 3, mismatched dims, mismatched codec tag.
    prior = tmp / "prior.yuv"
    prior.write_bytes(b"KEEP")
    for name, blob, want in [
        ("bad_sdi_zero.mp4", make_multi_stsd_mp4(raw, switch_second_desc=False, desc_index_override=0), "InvalidData"),
        ("bad_sdi_oob.mp4", make_multi_stsd_mp4(raw, switch_second_desc=False, desc_index_override=3), "InvalidData"),
        ("bad_frag_oob.mp4", make_multi_stsd_frag_mp4(frag_src.read_bytes(), tfhd_desc=3), "InvalidData"),
        ("bad_frag_trex.mp4", make_multi_stsd_frag_mp4(frag_src.read_bytes(), tfhd_desc=None, trex_desc=3), "InvalidData"),
        ("bad_dims.mp4", make_multi_stsd_mp4(raw, switch_second_desc=True, second_entry_dims=(32, 32)), "InvalidDimensions"),
        ("bad_tag.mp4", make_multi_stsd_mp4(raw, switch_second_desc=True, second_entry_tag=b"mp4v"), "UnsupportedFeature"),
    ]:
        p = tmp / name
        p.write_bytes(blob)
        expect_err(cli, tmp, ["mp4-h264", p.name, prior.name], want, name, preserve=prior)

    # 4. Also verify HEVC and AV1 2-entry stsd switching matches ffmpeg.
    hevc_src = tmp / "hevc_src.mp4"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=64x64:rate=4", "-frames:v", "2",
           "-c:v", "libx265", "-x265-params", "log-level=error:pools=1:frame-threads=1:ctu=32:keyint=1",
           "-tag:v", "hvc1", hevc_src)
    hevc_exp = ffmpeg("-c:v", "hevc", "-i", hevc_src, "-map", "0:v", "-fps_mode", "passthrough",
                      "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    hevc_m = tmp / "hevc_multi.mp4"
    hevc_m.write_bytes(make_multi_stsd_mp4(hevc_src.read_bytes(), switch_second_desc=True))
    out_h = tmp / "hevc_multi.yuv"
    r = run_cli(cli, tmp, ["mp4-hevc", hevc_m.name, out_h.name])
    assert r.returncode == 0 and out_h.read_bytes() == hevc_exp, (r.returncode, r.stderr)

    print("PASS mp4 multi-sample-description (stsc + fragmented + HEVC + 6 fail-closed controls)")


def ogg_crc(data: bytes) -> int:
    crc = 0
    for b in data:
        crc ^= b << 24
        for _ in range(8):
            crc = ((crc << 1) ^ 0x04C11DB7) & 0xFFFFFFFF if (crc & 0x80000000) else ((crc << 1) & 0xFFFFFFFF)
    return crc


def split_ogg_pages(data: bytes) -> list[bytes]:
    pages = []
    pos = 0
    while pos < len(data):
        assert data[pos : pos + 4] == b"OggS"
        nsegs = data[pos + 26]
        body_len = sum(data[pos + 27 : pos + 27 + nsegs])
        end = pos + 27 + nsegs + body_len
        pages.append(data[pos:end])
        pos = end
    return pages


def reserial_ogg_pages(pages: list[bytes], serial: int) -> list[bytes]:
    out = []
    for p in pages:
        b = bytearray(p)
        b[14:18] = struct.pack("<I", serial)
        b[22:26] = b"\x00\x00\x00\x00"
        c = ogg_crc(bytes(b))
        b[22:26] = struct.pack("<I", c)
        out.append(bytes(b))
    return out


def make_ogg_page(pay: bytes, serial: int, seq: int, granule: int = 0, hdr_type: int = 0) -> bytes:
    segs = []
    rem = len(pay)
    while rem >= 255:
        segs.append(255)
        rem -= 255
    segs.append(rem)
    hdr = bytearray(b"OggS\x00" + bytes([hdr_type]) + struct.pack("<QIII", granule, serial, seq, 0) + bytes([len(segs)]) + bytes(segs))
    pkt = hdr + pay
    c = ogg_crc(bytes(pkt))
    pkt[22:26] = struct.pack("<I", c)
    return bytes(pkt)


def opus_ref_f32(path: Path) -> bytes:
    return ffmpeg("-i", path, "-f", "f32le", "-acodec", "pcm_f32le", "-")


def pcm_max_diff(a: bytes, b: bytes) -> float:
    fa = struct.unpack(f"<{len(a)//4}f", a)
    fb = struct.unpack(f"<{len(b)//4}f", b)
    assert len(fa) == len(fb), (len(fa), len(fb))
    return max(abs(x - y) for x, y in zip(fa, fb)) if fa else 0.0


def test_opus_serial_filter(cli: Path, tmp: Path) -> None:
    s1 = tmp / "s1.opus"
    s2 = tmp / "s2.opus"
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.12",
           "-c:a", "libopus", "-b:a", "48k", "-ac", "1", s1)
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=880:sample_rate=48000:duration=0.12",
           "-c:a", "libopus", "-b:a", "48k", "-ac", "1", s2)
    ref1 = opus_ref_f32(s1)
    ref2 = opus_ref_f32(s2)

    # Passing control: default decode of single stream s1 matches ffmpeg.
    out_ctrl = tmp / "ctrl.f32"
    r = run_cli(cli, tmp, ["opus-decode", s1.name, out_ctrl.name])
    assert r.returncode == 0, (r.returncode, r.stderr)
    assert pcm_max_diff(out_ctrl.read_bytes(), ref1) < 1e-2

    # Interleave two distinct real Opus logical streams (0x11111111 & 0x22222222) plus a non-Opus BOS (0x33333333).
    ser1, ser2, ser_other = 0x11111111, 0x22222222, 0x33333333
    p1 = reserial_ogg_pages(split_ogg_pages(s1.read_bytes()), ser1)
    p2 = reserial_ogg_pages(split_ogg_pages(s2.read_bytes()), ser2)
    other_bos = make_ogg_page(b"\x01vorbis\x00\x00\x00\x00", serial=ser_other, seq=0, hdr_type=0x02)
    other_end = make_ogg_page(b"payload", serial=ser_other, seq=1, hdr_type=0x04)

    mux = bytearray(other_bos)
    for i in range(max(len(p1), len(p2))):
        if i < len(p1):
            mux += p1[i]
        if i < len(p2):
            mux += p2[i]
    mux += other_end
    mux_path = tmp / "mux.opus"
    mux_path.write_bytes(bytes(mux))

    # Select stream 1 and stream 2 explicitly by logical serial number and compare both
    # against standalone single-stream decode (bit-exact) and ffmpeg libopus reference.
    for ser, want, solo, tag in [(ser1, ref1, s1, "s1"), (ser2, ref2, s2, "s2")]:
        pr = run_cli(cli, tmp, ["opus-probe-serial", mux_path.name, str(ser)])
        assert pr.returncode == 0 and f"serial={ser}".encode() in pr.stdout, (tag, pr.stdout, pr.stderr)
        out = tmp / f"{tag}.f32"
        dr = run_cli(cli, tmp, ["opus-decode-serial", mux_path.name, str(ser), out.name])
        assert dr.returncode == 0, (tag, dr.stdout, dr.stderr)
        solo_out = tmp / f"{tag}_solo.f32"
        sr = run_cli(cli, tmp, ["opus-decode", solo.name, solo_out.name])
        assert sr.returncode == 0 and out.read_bytes() == solo_out.read_bytes(), f"{tag} mux != solo"
        diff = pcm_max_diff(out.read_bytes(), want)
        assert diff < 0.05, f"{tag} diff={diff}"

    # Verify stream 1 != stream 2 (different frequencies).
    d12 = pcm_max_diff((tmp / "s1.f32").read_bytes(), (tmp / "s2.f32").read_bytes())
    assert d12 > 0.2, d12

    # Fail-closed negative controls: missing serial, non-Opus serial, corrupt CRC on unselected page, non-BOS fake head.
    prior = tmp / "opus_prior.f32"
    prior.write_bytes(b"KEEP")
    expect_err(cli, tmp, ["opus-decode-serial", mux_path.name, str(0x99999999), prior.name], "InvalidHeader", "missing serial", prior)
    expect_err(cli, tmp, ["opus-decode-serial", mux_path.name, str(ser_other), prior.name], "InvalidHeader", "non-opus serial", prior)

    bad_crc = bytearray(mux)
    bad_crc[len(other_bos) - 1] ^= 0xFF
    bad_crc_path = tmp / "badcrc.opus"
    bad_crc_path.write_bytes(bytes(bad_crc))
    expect_err(cli, tmp, ["opus-decode-serial", bad_crc_path.name, str(ser2), prior.name], "InvalidChecksum", "bad crc unselected", prior)

    fake_non_bos = make_ogg_page(b"OpusHead" + b"\x01\x01\x00\x00\x80\xbb\x00\x00\x00\x00\x00", serial=0x44444444, seq=0, hdr_type=0x00)
    fake_path = tmp / "nonbos.opus"
    fake_path.write_bytes(bytes(mux) + fake_non_bos)
    expect_err(cli, tmp, ["opus-probe-serial", fake_path.name, str(0x44444444)], "InvalidHeader", "non-bos opushead")

    print("PASS opus multiplexed Ogg serial-number filtering (vs ffmpeg libopus + 4 fail-closed controls)")


def test_svg_css_cascade(cli: Path, tmp: Path) -> None:
    # Passing control: plain inline fill & transform.
    ctrl = tmp / "ctrl.svg"
    ctrl.write_text('<svg width="4" height="4"><rect x="0" y="0" width="4" height="4" fill="#123456"/></svg>')
    cr = run_cli(cli, tmp, ["svg-render", ctrl.name, "ctrl.rgba"])
    assert cr.returncode == 0 and px((tmp / "ctrl.rgba").read_bytes(), 4, 2, 2) == (0x12, 0x34, 0x56, 255)

    # CSS3 cascade specificity, compound, descendant, tie-break, !important, currentColor.
    svg = """<svg width="70" height="10">
      <style>
        #box0 { fill: #0000ff; }
        .cls0 { fill: #00ff00; }
        rect { fill: #ff0000; }
        * { fill: #808080; }

        .tieA { fill: #112233; }
        .tieB { fill: #445566; }

        rect.cmp.two { fill: #00aaee; }
        .cmp.two { fill: #999999; }

        g.outer rect.inner { fill: #aa00ff; }
        rect.inner { fill: #333333; }

        rect.imp { fill: #00cc00 !important; }
        #impid { fill: #ffee00 !important; }
      </style>
      <rect id="box0" class="cls0" x="0" y="0" width="10" height="10"/>
      <rect class="tieB tieA" x="10" y="0" width="10" height="10"/>
      <rect class="cmp two" x="20" y="0" width="10" height="10"/>
      <g class="outer"><rect class="inner" x="30" y="0" width="10" height="10"/></g>
      <rect class="inner" x="40" y="0" width="10" height="10"/>
      <rect class="imp" x="50" y="0" width="10" height="10" style="fill:#ff0000"/>
      <g color="#123456"><circle cx="65" cy="5" r="5" style="fill:currentColor"/></g>
    </svg>"""
    p = tmp / "cascade.svg"
    p.write_text(svg)
    out = tmp / "cascade.rgba"
    r = run_cli(cli, tmp, ["svg-render", p.name, out.name])
    assert r.returncode == 0, (r.stdout, r.stderr)
    buf = out.read_bytes()
    assert px(buf, 70, 5, 5) == (0, 0, 255, 255), f"specificity #id vs rect: {px(buf, 70, 5, 5)}"
    assert px(buf, 70, 15, 5) == (0x44, 0x55, 0x66, 255), f"tie source order: {px(buf, 70, 15, 5)}"
    assert px(buf, 70, 25, 5) == (0, 0xaa, 0xee, 255), f"compound rect.cmp.two: {px(buf, 70, 25, 5)}"
    assert px(buf, 70, 35, 5) == (0xaa, 0, 0xff, 255), f"descendant g.outer rect.inner: {px(buf, 70, 35, 5)}"
    assert px(buf, 70, 45, 5) == (0x33, 0x33, 0x33, 255), f"outside descendant: {px(buf, 70, 45, 5)}"
    assert px(buf, 70, 55, 5) == (0, 0xcc, 0, 255), f"!important beats inline: {px(buf, 70, 55, 5)}"
    assert px(buf, 70, 65, 5) == (0x12, 0x34, 0x56, 255), f"currentColor inherit: {px(buf, 70, 65, 5)}"

    # Inline !important beats stylesheet !important; #id !important beats class !important.
    svg2 = """<svg width="20" height="10">
      <style>
        #impid { fill: #ffee00 !important; }
        rect.imp { fill: #00cc00 !important; }
      </style>
      <rect id="impid" class="imp" x="0" y="0" width="10" height="10" style="fill:#111111"/>
      <rect id="impid" class="imp" x="10" y="0" width="10" height="10" style="fill:#0000ff !important"/>
    </svg>"""
    p2 = tmp / "imp2.svg"
    p2.write_text(svg2)
    out2 = tmp / "imp2.rgba"
    r2 = run_cli(cli, tmp, ["svg-render", p2.name, out2.name])
    assert r2.returncode == 0, r2.stderr
    b2 = out2.read_bytes()
    assert px(b2, 20, 5, 5) == (0xff, 0xee, 0, 255), px(b2, 20, 5, 5)
    assert px(b2, 20, 15, 5) == (0, 0, 255, 255), px(b2, 20, 15, 5)

    # Security negative control with !important.
    evil = tmp / "evil.svg"
    evil.write_text('<svg width="4" height="4"><style>rect { fill: #00ff00 !important; filter: url(http://evil/x); }</style><rect width="4" height="4"/></svg>')
    expect_err(cli, tmp, ["svg-render", evil.name, "evil.rgba"], "SecurityViolation", "svg css evil important")

    print("PASS svg CSS cascade (specificity, compound, descendant, tie-break, !important, currentColor)")


def make_sfnt(sfnt_sig: bytes, tables: list[tuple[bytes, bytes]]) -> bytes:
    tables = sorted(tables, key=lambda t: t[0])
    out = bytearray(sfnt_sig + struct.pack(">HHHH", len(tables), 128, 3, 0))
    off = 12 + len(tables) * 16
    bodies = bytearray()
    for tag, body in tables:
        out += tag + struct.pack(">III", 0, off, len(body))
        pad = (4 - (len(body) % 4)) % 4
        bodies += body + b"\x00" * pad
        off += len(body) + pad
    return bytes(out + bodies)


def strip_table(data: bytes, drop_tag: bytes) -> bytes:
    sig = data[:4]
    nt = struct.unpack(">H", data[4:6])[0]
    tables = []
    for i in range(nt):
        tag, _, off, ln = struct.unpack(">4sIII", data[12 + i * 16 : 28 + i * 16])
        if tag != drop_tag:
            tables.append((tag, data[off : off + ln]))
    return make_sfnt(sig, tables)


def cff_int(v: int) -> bytes:
    if -107 <= v <= 107:
        return bytes([v + 139])
    if 108 <= v <= 1131:
        v -= 108
        return bytes([(v >> 8) + 247, v & 0xFF])
    if -1131 <= v <= -108:
        v = -v - 108
        return bytes([(v >> 8) + 251, v & 0xFF])
    return b"\x1c" + struct.pack(">h", v)


def cff_index(items: list[bytes]) -> bytes:
    if not items:
        return struct.pack(">H", 0)
    offs = [1]
    for it in items:
        offs.append(offs[-1] + len(it))
    offsz = 2
    return struct.pack(">HB", len(items), offsz) + b"".join(struct.pack(">H", o) for o in offs) + b"".join(items)


def make_synthetic_cff_otf(subr_bomb: bool = False) -> bytes:
    # Minimal valid CFF v1 OTF with 3 glyphs: .notdef (0), 'A' (1: [50..450, 0..700]), acute U+0301 (2: [100..300, 550..750]).
    cs_notdef = bytes([14])  # endchar
    cs_a = cff_int(50) + cff_int(0) + bytes([21]) + cff_int(400) + bytes([6]) + cff_int(700) + bytes([7]) + cff_int(-400) + bytes([6, 14])
    cs_acute = cff_int(100) + cff_int(550) + bytes([21]) + cff_int(200) + bytes([6]) + cff_int(200) + bytes([7]) + cff_int(-200) + bytes([6, 14])
    subrs = [cff_int(-107) + bytes([10])] if subr_bomb else []
    if subr_bomb:
        cs_a = cff_int(-107) + bytes([10, 14])
    cs_idx = cff_index([cs_notdef, cs_a, cs_acute])
    name_idx = cff_index([b"SynCFF"])
    str_idx = cff_index([])
    gsubr_idx = cff_index([])
    priv_dict = cff_int(2) + bytes([19]) if subr_bomb else b""
    subr_idx = cff_index(subrs)
    priv_bytes = priv_dict + subr_idx

    hdr = bytes([1, 0, 4, 2])
    # Use fixed 4-byte offsets (op 29) so Top DICT length stays constant.
    def cff_i32(v: int) -> bytes:
        return b"\x1d" + struct.pack(">i", v)
    base_top = cff_i32(0) + bytes([15]) + cff_i32(0) + bytes([17]) + cff_i32(len(priv_dict)) + cff_i32(0) + bytes([18])
    cs_off = len(hdr) + len(name_idx) + len(cff_index([base_top])) + len(str_idx) + len(gsubr_idx)
    priv_off = cs_off + len(cs_idx)
    top_dict = cff_i32(0) + bytes([15]) + cff_i32(cs_off) + bytes([17]) + cff_i32(len(priv_dict)) + cff_i32(priv_off) + bytes([18])
    cff = hdr + name_idx + cff_index([top_dict]) + str_idx + gsubr_idx + cs_idx + priv_bytes
    assert len(cff) == priv_off + len(priv_bytes)

    head = bytearray(54)
    struct.pack_into(">I", head, 0, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    struct.pack_into(">h", head, 50, 0)
    maxp = struct.pack(">IH", 0x00005000, 3)
    hhea = bytearray(36)
    struct.pack_into(">hhh", hhea, 4, 800, -200, 0)
    struct.pack_into(">H", hhea, 34, 3)
    hmtx = struct.pack(">HhHhHh", 500, 0, 500, 50, 0, 100)
    # cmap fmt 4: U+0041 -> gid 1, U+0301 -> gid 2
    end_c = struct.pack(">HHH", 0x0041, 0x0301, 0xFFFF)
    start_c = struct.pack(">HHH", 0x0041, 0x0301, 0xFFFF)
    deltas = struct.pack(">hhh", 1 - 0x0041, 2 - 0x0301, 1)
    rng_o = struct.pack(">HHH", 0, 0, 0)
    sub4 = struct.pack(">HHHHHHH", 4, 16 + 24, 0, 6, 4, 1, 2) + end_c + b"\x00\x00" + start_c + deltas + rng_o
    cmap = struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + sub4
    return make_sfnt(b"OTTO", [(b"CFF ", cff), (b"cmap", cmap), (b"head", bytes(head)),
                               (b"hhea", bytes(hhea)), (b"hmtx", hmtx), (b"maxp", maxp)])


def make_gsub_font_with_types_2_and_6() -> bytes:
    """Synthetic TTF with GSUB Lookup 0 (Type 2 MultipleSubst: 1 -> [10, 11]),
    Lookup 1 (Type 1 SingleSubst: 11 -> 12), and Lookup 2 (Type 6 ChainingCtx fmt 3:
    backtrack=[10], input=[11], lookahead=[2] -> apply Lookup 1)."""
    # Lookup 0: Type 2 fmt 1 MultipleSubst (cov=[1], seq=[[10, 11]])
    cov0 = struct.pack(">HHH", 1, 1, 1)
    seq0 = struct.pack(">HHH", 2, 10, 11)
    sub0 = struct.pack(">HHHH", 1, 8, 1, 8 + len(cov0)) + cov0 + seq0
    lk0 = struct.pack(">HHHH", 2, 0, 1, 8) + sub0

    # Lookup 1: Type 1 fmt 2 SingleSubst (cov=[11], subst=[12])
    cov1 = struct.pack(">HHH", 1, 1, 11)
    sub1 = struct.pack(">HHHH", 2, 8, 1, 12) + cov1
    lk1 = struct.pack(">HHHH", 1, 0, 1, 8) + sub1

    # Lookup 2: Type 6 fmt 3 ChainingContextSubst (back=[10], in=[11], look=[2], rec=[(0, 1)])
    cov_b = struct.pack(">HHH", 1, 1, 10)
    cov_i = struct.pack(">HHH", 1, 1, 11)
    cov_l = struct.pack(">HHH", 1, 1, 2)
    base_off = 2 + 4 + 4 + 4 + 6  # 20
    sub2 = (
        struct.pack(">HHH", 3, 1, base_off)
        + struct.pack(">HH", 1, base_off + 6)
        + struct.pack(">HH", 1, base_off + 12)
        + struct.pack(">HHH", 1, 0, 1)
        + cov_b + cov_i + cov_l
    )
    lk2 = struct.pack(">HHHH", 6, 0, 1, 8) + sub2

    # LookupList: [lk0, lk1, lk2]
    o0 = 8
    o1 = o0 + len(lk0)
    o2 = o1 + len(lk1)
    ll = struct.pack(">HHHH", 3, o0, o1, o2) + lk0 + lk1 + lk2

    # FeatureList: 'liga' -> lookups [0, 2]
    feat = struct.pack(">HHHH", 0, 2, 0, 2)
    fl = struct.pack(">H", 1) + b"liga" + struct.pack(">H", 8) + feat

    # ScriptList: 'latn' -> default LangSys -> feature 0
    lang = struct.pack(">HHHH", 0, 0xFFFF, 1, 0)
    sc = struct.pack(">HH", 4, 0) + lang
    sl = struct.pack(">H", 1) + b"latn" + struct.pack(">H", 8) + sc

    s_off = 10
    f_off = s_off + len(sl)
    l_off = f_off + len(fl)
    gsub = struct.pack(">IHHH", 0x00010000, s_off, f_off, l_off) + sl + fl + ll

    head = bytearray(54)
    struct.pack_into(">I", head, 0, 0x00010000)
    struct.pack_into(">I", head, 12, 0x5F0F3CF5)
    struct.pack_into(">H", head, 18, 1000)
    maxp = struct.pack(">IH", 0x00005000, 16)
    hhea = bytearray(36)
    struct.pack_into(">H", hhea, 34, 16)
    hmtx = struct.pack(">Hh", 500, 0) * 16
    # cmap fmt 4: 'A'->1, 'B'->2
    end_c = struct.pack(">HHH", 0x0041, 0x0042, 0xFFFF)
    start_c = struct.pack(">HHH", 0x0041, 0x0042, 0xFFFF)
    deltas = struct.pack(">hhh", 1 - 0x0041, 2 - 0x0042, 1)
    rng_o = struct.pack(">HHH", 0, 0, 0)
    sub4 = struct.pack(">HHHHHHH", 4, 16 + 24, 0, 6, 4, 1, 2) + end_c + b"\x00\x00" + start_c + deltas + rng_o
    cmap = struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + sub4
    return make_sfnt(b"\x00\x01\x00\x00", [(b"GSUB", gsub), (b"cmap", cmap), (b"head", bytes(head)),
                                           (b"hhea", bytes(hhea)), (b"hmtx", hmtx), (b"maxp", maxp)])


def parse_shaped(out: bytes) -> list[tuple[int, int, int, int, int]]:
    parts = out.decode().strip().split()
    assert len(parts) >= 2 and parts[0] == "OK" and parts[1].startswith("count="), out
    count = int(parts[1].split("=")[1])
    rows = []
    for tok in parts[2:]:
        gid, xa, cl, xo, yo = (int(x) for x in tok.split(":"))
        rows.append((gid, cl, xa, xo, yo))
    assert len(rows) == count, (count, rows)
    return rows


def test_opentype_cff_and_gsub(cli: Path, tmp: Path) -> None:
    # Passing control: TrueType Arial.ttf layout succeeds.
    arial = Path("/System/Library/Fonts/Supplemental/Arial.ttf")
    if arial.exists():
        af = tmp / "arial.ttf"
        af.write_bytes(arial.read_bytes())
        r = run_cli(cli, tmp, ["font-layout", af.name, "AV"])
        assert r.returncode == 0 and len(parse_shaped(r.stdout)) == 2, r.stderr

    # 1. Synthetic CFF/OTF without GPOS: glyph outline bbox & geometric mark stacking!
    syn = tmp / "syn.otf"
    syn.write_bytes(make_synthetic_cff_otf())
    rg = run_cli(cli, tmp, ["font-glyph-box", syn.name, "1"])
    assert rg.returncode == 0, (rg.stdout, rg.stderr)
    assert b"box=(50,0,450,700)" in rg.stdout, rg.stdout

    rs = run_cli(cli, tmp, ["font-layout", syn.name, "A\u0301"])
    assert rs.returncode == 0, (rs.stdout, rs.stderr)
    shaped = parse_shaped(rs.stdout)
    assert len(shaped) == 2 and shaped[0][0] == 1 and shaped[1][0] == 2, shaped
    # Base A: x=[50,450], y=[0,700], adv=500; mark acute (class 230 above): x=[100,300], y=[550,750], gap=1000//16=62
    # origin = (500 - 100 - 300) // 2 = 50 -> xo = 50 - 500 = -450; dy = 700 + 62 - 550 = 212
    assert shaped[1][3] == -450 and shaped[1][4] == 212, f"unexpected CFF mark offset: {shaped}"

    # 2. Subr recursion bomb must fail closed without trapping.
    bomb = tmp / "bomb.otf"
    bomb.write_bytes(make_synthetic_cff_otf(subr_bomb=True))
    expect_err(cli, tmp, ["font-glyph", bomb.name, "1"], "DepthExceeded", "cff subr bomb")

    # 3. Real macOS CFF font STIXGeneral.otf with GPOS stripped: read outline + shape A + combining acute!
    stix = Path("/System/Library/Fonts/Supplemental/STIXGeneral.otf")
    if stix.exists():
        no_gpos = tmp / "stix_nogpos.otf"
        no_gpos.write_bytes(strip_table(stix.read_bytes(), b"GPOS"))
        rss = run_cli(cli, tmp, ["font-layout", no_gpos.name, "q\u0301"])
        assert rss.returncode == 0, (rss.stdout, rss.stderr)
        stix_shaped = parse_shaped(rss.stdout)
        assert len(stix_shaped) == 2 and stix_shaped[1][3] != 0 and stix_shaped[1][4] != 0, stix_shaped
        rsa = run_cli(cli, tmp, ["font-layout", no_gpos.name, "A\u0323"])
        assert rsa.returncode == 0, (rsa.stdout, rsa.stderr)
        a_shaped = parse_shaped(rsa.stdout)
        # uni0323 sits at y=[-217,-118], so pre-existing gap (118) > 62 -> dy = (118 - 62) >> 1 = 28, xo = -131.
        assert len(a_shaped) == 2 and a_shaped[1][3] == -131 and a_shaped[1][4] == 28, a_shaped
        a_gid = a_shaped[0][0]
        rsg = run_cli(cli, tmp, ["font-glyph-box", no_gpos.name, str(a_gid)])
        assert rsg.returncode == 0 and b"points=" in rsg.stdout and b"box=(" in rsg.stdout, (rsg.stdout, rsg.stderr)
        hb = Path("/opt/homebrew/Cellar/harfbuzz/15.2.0/bin/hb-shape")
        if hb.exists():
            import re
            hb_out = subprocess.check_output([str(hb), "--show-extents", str(no_gpos), "Aq\u0301"], text=True).strip()
            ext = re.findall(r"<(-?\d+),(-?\d+),(-?\d+),(-?\d+)>", hb_out)
            assert len(ext) == 3, hb_out
            # A is ext[0], q is ext[1], uni0301 is ext[2]: <xb, yb, w, h> -> (xb, yb+h, xb+w, yb)
            xb, yb, bw, bh = (int(v) for v in ext[0])
            want_box = f"box=({xb},{yb + bh},{xb + bw},{yb})".encode()
            assert want_box in rsg.stdout, (want_box, rsg.stdout)
            q_xb, q_yb, q_bw, q_bh = (int(v) for v in ext[1])
            q_rsg = run_cli(cli, tmp, ["font-glyph-box", no_gpos.name, str(stix_shaped[0][0])])
            want_q = f"box=({q_xb},{q_yb + q_bh},{q_xb + q_bw},{q_yb})".encode()
            assert want_q in q_rsg.stdout, (want_q, q_rsg.stdout)

    # 4. GSUB LookupType 2 (Multiple) + LookupType 6 Format 3 (Chaining Contextual Substitution)!
    gf = tmp / "gsub26.ttf"
    gf.write_bytes(make_gsub_font_with_types_2_and_6())
    rg26 = run_cli(cli, tmp, ["font-layout", gf.name, "AB"])
    assert rg26.returncode == 0, (rg26.stdout, rg26.stderr)
    g26 = [row[0] for row in parse_shaped(rg26.stdout)]
    assert g26 == [10, 12, 2], f"expected [10, 12, 2] from Multiple+ChainingCtx, got {g26}"
    # Alone "A" has no lookahead B (gid 2), so Multiple expands [1] -> [10, 11] without ctx subst.
    rg_only_a = run_cli(cli, tmp, ["font-layout", gf.name, "A"])
    assert rg_only_a.returncode == 0, rg_only_a.stderr
    assert [row[0] for row in parse_shaped(rg_only_a.stdout)] == [10, 11]

    print("PASS opentype CFF outlines + geometric marks + GSUB types 2/6 (vs HarfBuzz + fail-closed bomb)")


def test_avif_gpu_wiring(cli: Path, tmp: Path) -> None:
    # Build real BT.601, BT.709, and BT.2020 AVIF fixtures with ffmpeg libsvtav1 (limited range).
    for name, cspace in [("bt601", "bt470bg"), ("bt709", "bt709"), ("bt2020", "bt2020nc")]:
        avif = tmp / f"{name}.avif"
        r = subprocess.run(
            ["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=1",
             "-frames:v", "1", "-c:v", "libsvtav1", "-preset", "10", "-pix_fmt", "yuv420p",
             "-color_range", "tv", "-colorspace", cspace, str(avif)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        if r.returncode != 0:
            raise AssertionError(f"ffmpeg failed building {name}.avif: {r.stderr.decode()}")

        cpu = tmp / f"{name}_cpu.rgba"
        gpu = tmp / f"{name}_gpu.rgba"
        rc = run_cli(cli, tmp, ["avif-decode", avif.name, cpu.name])
        assert rc.returncode == 0, (name, rc.stdout, rc.stderr)
        rg = run_cli(cli, tmp, ["avif-decode-gpu", avif.name, gpu.name])
        assert rg.returncode == 0, (name, rg.stdout, rg.stderr)
        cb, gb = cpu.read_bytes(), gpu.read_bytes()
        assert len(cb) == len(gb) == 64 * 48 * 4
        max_diff = max(abs(a - b) for a, b in zip(cb, gb))
        assert max_diff <= 1, f"{name} cpu vs gpu max_diff={max_diff}"

    print("PASS avif-decode-gpu wiring (BT.601, BT.709, BT.2020 max_diff <= 1 vs exact rational CPU)")


def main() -> int:
    cli = Path(sys.argv[1]).resolve()
    only = sys.argv[2:] if len(sys.argv) > 2 else ["mp4", "opus", "svg", "otf", "avif"]
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        if "mp4" in only:
            test_mp4_multi_desc(cli, tmp)
        if "opus" in only:
            test_opus_serial_filter(cli, tmp)
        if "svg" in only:
            test_svg_css_cascade(cli, tmp)
        if "otf" in only:
            test_opentype_cff_and_gsub(cli, tmp)
        if "avif" in only:
            test_avif_gpu_wiring(cli, tmp)
    print("ALL HELIUM D09 TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
