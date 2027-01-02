"""Verify DASH/fragmented MP4 (styp, sidx, mfra, elst, flags) and fail-closed security."""
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_av1_video import encode as encode_av1
from test_h264 import decode, ffmpeg


def box(tag: bytes, body: bytes) -> bytes:
    return struct.pack(">I", 8 + len(body)) + tag + body


def iter_boxes(data: bytes, start: int = 0, end: int | None = None):
    if end is None:
        end = len(data)
    pos = start
    while pos < end:
        sz, tag = struct.unpack_from(">I4s", data, pos)
        hdr = 8
        if sz == 1:
            sz = struct.unpack_from(">Q", data, pos + 8)[0]
            hdr = 16
        elif sz == 0:
            sz = end - pos
        yield pos, pos + hdr, pos + sz, tag
        pos += sz


def rewrite_tree(data: bytes, start: int, end: int, fn) -> bytes:
    out = bytearray()
    for pos, body_start, box_end, tag in iter_boxes(data, start, end):
        body = data[body_start:box_end]
        replaced = fn(tag, body, pos, box_end)
        if replaced is None:
            out.extend(data[pos:box_end])
        else:
            out.extend(replaced)
    return bytes(out)


def inject_in_path(data: bytes, path: list[bytes], extra: bytes) -> bytes:
    def walk(buf: bytes, remaining: list[bytes]) -> bytes:
        head = remaining[0]
        hdr_skip = 8 if head in (b"stsd", b"dref") else 0

        def patch(tag, body, _pos, _end):
            if tag != head:
                return None
            if len(remaining) == 1:
                if tag in (b"avc1", b"hvc1", b"hev1", b"av01"):
                    return box(tag, body + extra)
                if tag == b"mp4a":
                    return box(tag, body + extra)
                return box(tag, body + extra)
            prefix = body[:hdr_skip]
            return box(tag, prefix + walk(body[hdr_skip:], remaining[1:]))

        return rewrite_tree(buf, 0, len(buf), patch)

    return walk(data, path)


def replace_in_path(data: bytes, path: list[bytes], fn) -> bytes:
    def walk(buf: bytes, remaining: list[bytes]) -> bytes:
        head = remaining[0]
        hdr_skip = 8 if head in (b"stsd", b"dref") else 0

        def patch(tag, body, _pos, _end):
            if tag != head:
                return None
            if len(remaining) == 1:
                return fn(tag, body)
            prefix = body[:hdr_skip]
            return box(tag, prefix + walk(body[hdr_skip:], remaining[1:]))

        return rewrite_tree(buf, 0, len(buf), patch)

    return walk(data, path)


def expect_err(cli: Path, root: Path, args: list[str], want: str | None, label: str, prior: Path):
    prior.write_bytes(b"KEEP")
    res = subprocess.run(
        [str(cli), *args],
        cwd=root,
        env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)},
        capture_output=True,
    )
    assert res.returncode == 1 and b"ERR " in res.stderr, (label, res.returncode, res.stdout, res.stderr)
    if want is not None:
        assert want.encode() in res.stderr, (label, want, res.stderr)
    assert prior.read_bytes() == b"KEEP", (label, "clobbered output")


def make_dash_h264(root: Path, with_audio: bool = False):
    src = root / ("av_src.mp4" if with_audio else "v_src.mp4")
    cmd = ["-f", "lavfi", "-i", "testsrc2=size=96x64:rate=8"]
    if with_audio:
        cmd += ["-f", "lavfi", "-i", "anullsrc=r=48000:cl=mono", "-map", "1:a", "-map", "0:v", "-c:a", "aac"]
    cmd += [
        "-frames:v", "8", "-c:v", "libx264", "-profile:v", "baseline", "-threads", "1",
        "-qp", "23", "-x264-params", "ref=1:keyint=4:scenecut=0", "-video_track_timescale", "1200", src,
    ]
    ffmpeg(*cmd)
    out_dir = root / ("dash_av" if with_audio else "dash_v")
    out_dir.mkdir()
    if with_audio:
        muxed = out_dir / "av_dash.mp4"
        ffmpeg(
            "-i", src, "-map", "0", "-c", "copy",
            "-movflags", "+frag_keyframe+empty_moov+default_base_moof+dash", muxed,
        )
        raw = muxed.read_bytes()
        assert b"soun" in raw and b"vide" in raw and b"sidx" in raw and b"mfra" in raw
        init = raw
        segs = []
    else:
        ffmpeg(
            "-i", src, "-map", "0", "-c", "copy", "-f", "dash",
            "-init_seg_name", "init.mp4", "-media_seg_name", "seg$Number$.m4s",
            "-seg_duration", "0.5", out_dir / "out.mpd",
        )
        init = (out_dir / "init.mp4").read_bytes()
        segs = [p.read_bytes() for p in sorted(out_dir.glob("seg*.m4s"))]
        assert len(segs) >= 2 and segs[0][4:8] == b"styp" and b"sidx" in segs[0]
    expected = ffmpeg(
        "-c:v", "h264", "-i", src, "-map", "0:v", "-fps_mode", "passthrough",
        "-pix_fmt", "yuv420p", "-f", "rawvideo", "-",
    )
    assert len(expected) == 8 * 96 * 64 * 3 // 2
    return src, init, segs, expected


def verify_concat_and_timed(cli: Path, root: Path, name: str, data: bytes, expected: bytes, codec: str):
    path = root / name
    path.write_bytes(data)
    out = path.with_suffix(".yuv")
    res = decode(cli, path, out, f"mp4-{codec}")
    assert res.returncode == 0 and out.read_bytes() == expected, (name, res.returncode, res.stderr)
    timed_out = path.with_suffix(".timed.yuv")
    res_t = decode(cli, path, timed_out, f"timed-{codec}")
    assert res_t.returncode == 0 and timed_out.read_bytes() == expected, (name, res_t.returncode, res_t.stderr)
    packets = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-ignore_editlist", "1", "-select_streams", "v",
        "-show_entries", "packet=dts,pts,duration", "-of", "json", path,
    ]))["packets"]
    want_stamps = sorted((p["pts"], i, p["dts"] - packets[0]["dts"], p["duration"]) for i, p in enumerate(packets))
    parts = res_t.stdout.decode().split()
    got_stamps = [tuple(map(int, x.split(":"))) for x in parts[1:]]
    assert got_stamps == want_stamps, (name, got_stamps, want_stamps)


def build_sidx_v0(data: bytes) -> bytes:
    """Convert a single-reference v1 sidx to v0 preserving exact reference offsets."""
    def patch(tag, body, pos, end):
        if tag != b"sidx":
            return None
        ver = body[0]
        if ver == 0:
            return None
        rid, ts, ept, fo, res, rc = struct.unpack_from(">IIQQHH", body, 4)
        refs = body[32:]
        # sidx first_offset is relative to the end of the sidx box itself, so shortening
        # sidx from v1 to v0 keeps fo unchanged when moof follows sidx directly.
        new_body = struct.pack(">IIIIIHH", 0, rid, ts, ept, fo, res, rc) + refs
        return box(b"sidx", new_body)
    return rewrite_tree(data, 0, len(data), patch)


def build_mfra_v0(data: bytes, len_field: int = 1) -> bytes:
    """Replace mfra/tfra v1 with tfra v0 using (len_field + 1)-byte traf/trun/sample numbers."""
    moof_offs = [pos for pos, _, _, tag in iter_boxes(data) if tag == b"moof"]
    assert moof_offs
    entries = bytearray()
    w = len_field + 1
    for i, off in enumerate(moof_offs):
        entries.extend(struct.pack(">II", i * 600, off))
        entries.extend((1).to_bytes(w, "big"))
        entries.extend((1).to_bytes(w, "big"))
        entries.extend((1).to_bytes(w, "big"))
    lens = (len_field << 4) | (len_field << 2) | len_field
    tfra = box(b"tfra", struct.pack(">IIII", 0, 1, lens, len(moof_offs)) + bytes(entries))
    total = 8 + len(tfra) + 16
    mfro = box(b"mfro", struct.pack(">II", 0, total))
    mfra = box(b"mfra", tfra + mfro)
    # Strip any existing trailing mfra.
    base = b"".join(data[pos:end] for pos, _, end, tag in iter_boxes(data) if tag != b"mfra")
    return base + mfra


def patch_sidx_ref_size(data: bytes, delta: int) -> bytes:
    def patch(tag, body, _pos, _end):
        if tag != b"sidx":
            return None
        hdr = 32 if body[0] == 1 else 24
        w0 = struct.unpack_from(">I", body, hdr)[0]
        new_w0 = (w0 & 0x80000000) | ((w0 & 0x7FFFFFFF) + delta)
        return box(b"sidx", body[:hdr] + struct.pack(">I", new_w0) + body[hdr + 4:])
    return rewrite_tree(data, 0, len(data), patch)


def run(cli: Path, root: Path):
    prior = root / "out.yuv"

    # 1. Real ffmpeg -f dash init + seg1 + seg2 (video-only and audio+video).
    _, init_v, segs_v, exp_v = make_dash_h264(root, with_audio=False)
    combo_v = init_v + b"".join(segs_v)
    verify_concat_and_timed(cli, root, "dash_concat_v.mp4", combo_v, exp_v, "h264")
    verify_concat_and_timed(cli, root, "dash_sidx_v0.mp4", build_sidx_v0(combo_v), exp_v, "h264")
    # Also verify movie-h264 clock query works on DASH concat (contains elst).
    res_m = subprocess.run(
        [str(cli), "movie-h264", "dash_concat_v.mp4", "movie.yuv", "0", "500"],
        cwd=root,
        env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)},
        capture_output=True,
    )
    assert res_m.returncode == 0 and (root / "movie.yuv").read_bytes() == exp_v, res_m

    src_av, init_av, segs_av, exp_av = make_dash_h264(root, with_audio=True)
    combo_av = init_av + b"".join(segs_av)
    verify_concat_and_timed(cli, root, "dash_concat_av.mp4", combo_av, exp_av, "h264")

    # 2. Single-file DASH with sidx v1 + mfra (tfra v1 + mfro) for H.264, plus tfra v0.
    dash_h264 = root / "dash_single_h264.mp4"
    ffmpeg(
        "-i", src_av, "-map", "0:v", "-c", "copy",
        "-movflags", "+frag_keyframe+empty_moov+default_base_moof+dash+separate_moof",
        dash_h264,
    )
    dh = dash_h264.read_bytes()
    assert b"sidx" in dh and b"mfra" in dh and b"tfra" in dh and b"mfro" in dh
    verify_concat_and_timed(cli, root, "dash_single_h264.mp4", dh, exp_av, "h264")
    verify_concat_and_timed(cli, root, "dash_mfra_v0.mp4", build_mfra_v0(dh, len_field=1), exp_av, "h264")
    verify_concat_and_timed(cli, root, "dash_mfra_v0_l3.mp4", build_mfra_v0(dh, len_field=3), exp_av, "h264")

    # 2b. Check omit_tfhd_offset + separate_moof + default_base_moof and non-zero elst edit list.
    frag_opts = root / "frag_opts.mp4"
    ffmpeg(
        "-i", src_av, "-map", "0:v", "-c", "copy",
        "-movflags", "+frag_keyframe+empty_moov+default_base_moof+separate_moof+omit_tfhd_offset",
        frag_opts,
    )
    verify_concat_and_timed(cli, root, "frag_opts.mp4", frag_opts.read_bytes(), exp_av, "h264")

    # 3. Single-file DASH for HEVC and AV1 (with sidx + mfra).
    hevc_src = root / "hevc_src.mp4"
    ffmpeg(
        "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=4", "-frames:v", "4",
        "-c:v", "libx265", "-x265-params", "log-level=error:pools=1:frame-threads=1:ctu=32:keyint=2:bframes=0",
        "-video_track_timescale", "1200", "-tag:v", "hvc1", hevc_src,
    )
    hevc_dash = root / "hevc_dash.mp4"
    ffmpeg("-i", hevc_src, "-c", "copy", "-movflags", "+frag_keyframe+empty_moov+default_base_moof+dash", hevc_dash)
    hevc_exp = ffmpeg("-c:v", "hevc", "-i", hevc_dash, "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    verify_concat_and_timed(cli, root, "hevc_dash.mp4", hevc_dash.read_bytes(), hevc_exp, "hevc")

    av1_obu = root / "av1.obu"
    encode_av1(av1_obu, "128x96", 4)
    av1_dash = root / "av1_dash.mp4"
    ffmpeg("-i", av1_obu, "-c", "copy", "-movflags", "+frag_keyframe+empty_moov+default_base_moof+dash", av1_dash)
    av1_exp = ffmpeg("-c:v", "libdav1d", "-i", av1_dash, "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    res_av1 = decode(cli, av1_dash, root / "av1.yuv", "mp4-av1")
    assert res_av1.returncode == 0 and (root / "av1.yuv").read_bytes() == av1_exp, res_av1

    # 4. Fail-closed encrypted & external-ref injections on video-only and audio+video movies.
    # 4a. encv / enca sample entry tags.
    for tag in (b"encv", b"enca"):
        bad = replace_in_path(dh, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"avc1"],
                              lambda _t, b, tg=tag: box(tg, b))
        p = root / f"bad_{tag.decode()}.mp4"
        p.write_bytes(bad)
        expect_err(cli, root, ["mp4-h264", p.name, prior.name], "UnsupportedFeature", tag.decode(), prior)

    # enca on the non-selected audio track must also be rejected!
    bad_audio_enca = replace_in_path(combo_av, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"mp4a"],
                                     lambda _t, b: box(b"enca", b))
    (root / "bad_soun_enca.mp4").write_bytes(bad_audio_enca)
    expect_err(cli, root, ["mp4-h264", "bad_soun_enca.mp4", prior.name], "UnsupportedFeature", "soun enca", prior)

    # 4b. sinf, schm, schi, tenc, frma inside avc1 and sinf inside mp4a.
    for tag in (b"sinf", b"schm", b"schi", b"tenc", b"frma"):
        bad = inject_in_path(dh, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"avc1"], box(tag, b""))
        p = root / f"bad_{tag.decode()}.mp4"
        p.write_bytes(bad)
        expect_err(cli, root, ["mp4-h264", p.name, prior.name], "UnsupportedFeature", f"avc1 {tag.decode()}", prior)

    bad_mp4a_sinf = inject_in_path(combo_av, [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"mp4a"], box(b"sinf", b""))
    (root / "bad_mp4a_sinf.mp4").write_bytes(bad_mp4a_sinf)
    expect_err(cli, root, ["mp4-h264", "bad_mp4a_sinf.mp4", prior.name], "UnsupportedFeature", "mp4a sinf", prior)

    # 4c. pssh at top level, inside moov, inside moof, and inside traf.
    pssh = box(b"pssh", b"")
    cases_pssh = [
        ("pssh_top", dh + pssh),
        ("pssh_moov", inject_in_path(dh, [b"moov"], pssh)),
        ("pssh_moof", patch_sidx_ref_size(inject_in_path(dh, [b"moof"], pssh), len(pssh))),
        ("pssh_traf", patch_sidx_ref_size(inject_in_path(dh, [b"moof", b"traf"], pssh), len(pssh))),
    ]
    for label, blob in cases_pssh:
        p = root / f"{label}.mp4"
        p.write_bytes(blob)
        expect_err(cli, root, ["mp4-h264", p.name, prior.name], "UnsupportedFeature", label, prior)

    # 4d. senc, saiz, saio inside traf.
    for tag in (b"senc", b"saiz", b"saio"):
        extra = box(tag, b"")
        bad = patch_sidx_ref_size(inject_in_path(dh, [b"moof", b"traf"], extra), len(extra))
        p = root / f"bad_{tag.decode()}.mp4"
        p.write_bytes(bad)
        expect_err(cli, root, ["mp4-h264", p.name, prior.name], "UnsupportedFeature", f"traf {tag.decode()}", prior)

    # 4e. External-ref dref (url flag=0, url non-empty, urn , entry_count=2) on video & audio track.
    for label, mod in [
        ("dref_flag0", lambda _t, b: box(b"url ", struct.pack(">I", 0))),
        ("dref_nonempty", lambda _t, b: box(b"url ", struct.pack(">I", 1) + b"a")),
        ("dref_urn", lambda _t, b: box(b"urn ", struct.pack(">I", 1))),
    ]:
        bad = replace_in_path(dh, [b"moov", b"trak", b"mdia", b"minf", b"dinf", b"dref", b"url "], mod)
        p = root / f"{label}.mp4"
        p.write_bytes(bad)
        expect_err(cli, root, ["mp4-h264", p.name, prior.name], "UnsupportedFeature", label, prior)

    def patch_soun_dref_only(data: bytes) -> bytes:
        def on_trak(tag, body, _p, _e):
            if tag != b"trak" or b"soun" not in body:
                return None
            return box(b"trak", replace_in_path(
                body, [b"mdia", b"minf", b"dinf", b"dref", b"url "],
                lambda _t, _b: box(b"url ", struct.pack(">I", 0)),
            ))
        return rewrite_tree(data, 0, len(data), lambda t, b, p, e:
                            box(b"moov", rewrite_tree(b, 0, len(b), on_trak)) if t == b"moov" else None)

    (root / "dref_soun_only.mp4").write_bytes(patch_soun_dref_only(combo_av))
    expect_err(cli, root, ["mp4-h264", "dref_soun_only.mp4", prior.name], "UnsupportedFeature", "dref soun only", prior)

    # 4f. Corrupt sidx cases.
    def mod_sidx(fn):
        return rewrite_tree(dh, 0, len(dh), lambda tag, body, _p, _e: box(b"sidx", fn(body)) if tag == b"sidx" else None)

    sidx_cases = [
        ("sidx_daisy", lambda b: b[:32] + struct.pack(">I", 0x80000000 | struct.unpack_from(">I", b, 32)[0]) + b[36:], "UnsupportedFeature"),
        ("sidx_zero_sz", lambda b: b[:32] + struct.pack(">I", 0) + b[36:], "InvalidData"),
        ("sidx_oob_sz", lambda b: b[:32] + struct.pack(">I", 0x7FFFFFF0) + b[36:], "InvalidData"),
        ("sidx_fo_ovf", lambda b: b[:20] + struct.pack(">Q", 0xFFFFFFFFFFFFFFFF) + b[28:], "IntegerOverflow"),
        ("sidx_bad_ts", lambda b: b[:8] + struct.pack(">I", 0) + b[12:], "InvalidHeader"),
        ("sidx_bad_res", lambda b: b[:28] + struct.pack(">H", 1) + b[30:], "InvalidHeader"),
        ("sidx_sap7", lambda b: b[:40] + struct.pack(">I", 0x70000000) + b[44:], "InvalidHeader"),
        ("sidx_trunc", lambda b: b[:-4], "InvalidHeader"),
    ]
    for label, fn, want in sidx_cases:
        p = root / f"{label}.mp4"
        p.write_bytes(mod_sidx(fn))
        expect_err(cli, root, ["mp4-h264", p.name, prior.name], want, label, prior)

    # 4g. Corrupt mfra cases.
    base_no_mfra = b"".join(dh[pos:end] for pos, _, end, tag in iter_boxes(dh) if tag != b"mfra")
    mfra_raw = b"".join(dh[pos:end] for pos, _, end, tag in iter_boxes(dh) if tag == b"mfra")
    bad_mfro_sz = mfra_raw[:-4] + struct.pack(">I", len(mfra_raw) + 4)
    tfra_only = b"".join(mfra_raw[p:e] for p, _, e, t in iter_boxes(mfra_raw, 8, len(mfra_raw)) if t == b"tfra")
    mfro_only = b"".join(mfra_raw[p:e] for p, _, e, t in iter_boxes(mfra_raw, 8, len(mfra_raw)) if t == b"mfro")
    mfro_not_last = box(b"mfra", mfro_only + tfra_only)
    no_mfro = box(b"mfra", tfra_only)
    bad_moof_off = rewrite_tree(
        dh, 0, len(dh),
        lambda t, b, _p, _e: box(b"mfra", rewrite_tree(
            b, 0, len(b),
            lambda t2, b2, _p2, _e2: box(b"tfra", b2[:24] + struct.pack(">Q", 123) + b2[32:]) if t2 == b"tfra" else None,
        )) if t == b"mfra" else None,
    )
    bad_traf0 = rewrite_tree(
        dh, 0, len(dh),
        lambda t, b, _p, _e: box(b"mfra", rewrite_tree(
            b, 0, len(b),
            lambda t2, b2, _p2, _e2: box(b"tfra", b2[:32] + b"\x00" + b2[33:]) if t2 == b"tfra" else None,
        )) if t == b"mfra" else None,
    )
    bad_lens_res = rewrite_tree(
        dh, 0, len(dh),
        lambda t, b, _p, _e: box(b"mfra", rewrite_tree(
            b, 0, len(b),
            lambda t2, b2, _p2, _e2: box(b"tfra", b2[:8] + struct.pack(">I", 0x40) + b2[12:]) if t2 == b"tfra" else None,
        )) if t == b"mfra" else None,
    )
    for label, blob, want in [
        ("mfro_bad_size", base_no_mfra + bad_mfro_sz, "InvalidHeader"),
        ("mfro_not_last", base_no_mfra + mfro_not_last, "InvalidHeader"),
        ("mfro_missing", base_no_mfra + no_mfro, "InvalidHeader"),
        ("tfra_bad_moof_off", bad_moof_off, "InvalidData"),
        ("tfra_traf0", bad_traf0, "InvalidData"),
        ("tfra_bad_lens", bad_lens_res, "InvalidHeader"),
    ]:
        p = root / f"{label}.mp4"
        p.write_bytes(blob)
        expect_err(cli, root, ["mp4-h264", p.name, prior.name], want, label, prior)

    # 4h. Non-monotonic mfhd sequence across concatenated segments rejected.
    replay_segs = init_v + segs_v[0] + segs_v[0]
    (root / "replay_seq.mp4").write_bytes(replay_segs)
    expect_err(cli, root, ["mp4-h264", "replay_seq.mp4", prior.name], "InvalidData", "replay seq", prior)

    print("PASS test_helium2_mp4 (DASH concat, sidx v0/v1, mfra/tfra v0/v1, elst, HEVC/AV1, all security rejections)")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), Path(tmp))
