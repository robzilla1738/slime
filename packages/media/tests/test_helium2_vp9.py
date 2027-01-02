"""Helium-2 VP9 tests: Profiles 1 & 3 (4:2:2, 4:4:0, 4:4:4, RGB), 8/10/12-bit,
render_width/render_height headers, and inter-frame scaled reference prediction.
Compares byte-for-byte against FFmpeg's native vp9 and libvpx-vp9 decoders.
"""
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile


def ffmpeg_bytes(*args):
    return subprocess.check_output(["ffmpeg", "-loglevel", "error", *args])


def run_cli(cli, folder, payload, mode):
    (folder / "in.bin").write_bytes(payload)
    out = folder / "out.raw"
    if out.exists():
        out.unlink()
    return subprocess.run(
        [str(cli), mode, "in.bin", "out.raw"],
        cwd=folder,
        text=True,
        capture_output=True,
        timeout=30,
        env={**os.environ, "SLIME_GRANT_FS_ROOT": str(folder)},
    )


def ref_raw(path, pix_fmt):
    a = ffmpeg_bytes("-c:v", "vp9", "-i", str(path), "-fps_mode", "passthrough",
                     "-pix_fmt", pix_fmt, "-f", "rawvideo", "-")
    b = ffmpeg_bytes("-c:v", "libvpx-vp9", "-i", str(path), "-fps_mode", "passthrough",
                     "-pix_fmt", pix_fmt, "-f", "rawvideo", "-")
    assert a == b, (path, pix_fmt, "ffmpeg vp9 and libvpx-vp9 disagree")
    return a


def split_ivf(data):
    assert data[:4] == b"DKIF" and data[8:12] == b"VP90"
    packets = []
    pos = 32
    while pos < len(data):
        n = struct.unpack_from("<I", data, pos)[0]
        packets.append(data[pos + 12:pos + 12 + n])
        pos += 12 + n
    assert pos == len(data)
    return packets


def build_ivf(w, h, packets):
    hdr = struct.pack("<4sHH4sHHIIII", b"DKIF", 0, 32, b"VP90", w, h, 12, 1, len(packets), 0)
    body = b"".join(struct.pack("<IQ", len(p), i) + p for i, p in enumerate(packets))
    return hdr + body


def encode_ivf(path, size, profile, pix_fmt, frames, extra=()):
    w, h = map(int, size.split("x"))
    if w % 2 or h % 2:
        source = f"testsrc2=size={w + (w % 2)}x{h + (h % 2)}:rate=12,format={pix_fmt},crop={w}:{h}:0:0:exact=1"
    else:
        source = f"testsrc2=size={size}:rate=12"
        if pix_fmt.startswith("gbrp"):
            source += f",format={pix_fmt}"
    subprocess.run([
        "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", source,
        "-frames:v", str(frames), "-c:v", "libvpx-vp9", "-profile:v", str(profile),
        "-pix_fmt", pix_fmt, "-threads", "1", "-lag-in-frames", "0", *extra,
        "-f", "ivf", "-y", str(path),
    ], check=True)
    data = path.read_bytes()
    return data, split_ivf(data)


def trace_header_end_bits(ivf_path, packet_index):
    trace = subprocess.run(
        ["ffmpeg", "-i", str(ivf_path), "-c:v", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"],
        text=True, capture_output=True, check=True,
    ).stderr
    parts = trace.split("Packet: ")
    block = parts[packet_index + 1]
    return int(re.search(r"(\d+)\s+header_size_in_bytes", block).group(1)) + 16


def show_existing_packet(profile, slot):
    if profile == 0:
        return bytes([0x88 | slot])
    if profile == 1:
        return bytes([0xA8 | slot])
    if profile == 2:
        return bytes([0x98 | slot])
    assert profile == 3
    return bytes([0xB4 | (slot >> 1), (slot & 1) << 7])


def expected_frame_bytes(w, h, sub_x, sub_y, depth):
    cw = w if sub_x == 0 else (w + 1) // 2
    ch = h if sub_y == 0 else (h + 1) // 2
    bps = 1 if depth == 8 else 2
    return (w * h + 2 * cw * ch) * bps


def first_diff(a, b):
    if len(a) != len(b):
        return ("len", len(a), len(b))
    for i, (x, y) in enumerate(zip(a, b)):
        if x != y:
            return (i, x, y)
    return None


def patch_render_size(pkt, profile, render_w, render_h, bit_pos_of_flag):
    bits = "".join(f"{b:08b}" for b in pkt)
    assert bits[bit_pos_of_flag] == "0", bits[bit_pos_of_flag - 4:bit_pos_of_flag + 4]
    new_bits = bits[:bit_pos_of_flag] + "1" + f"{render_w - 1:016b}" + f"{render_h - 1:016b}" + bits[bit_pos_of_flag + 1:]
    new_bits += "0" * (-len(new_bits) % 8)
    return int(new_bits, 2).to_bytes(len(new_bits) // 8, "big")


def test_profiles_1_and_3(cli, root):
    cases = [
        # (profile, pix_fmt, depth, sub_x, sub_y, size, lossless, frames)
        (1, "yuv422p", 8, 1, 0, "134x94", True, 5),
        (1, "yuv422p", 8, 1, 0, "134x94", False, 7),
        (1, "yuv422p", 8, 1, 0, "65x49", False, 4),
        (1, "yuv440p", 8, 0, 1, "98x70", False, 4),
        (1, "yuv444p", 8, 0, 0, "134x94", True, 5),
        (1, "yuv444p", 8, 0, 0, "134x94", False, 7),
        (1, "yuv444p", 8, 0, 0, "65x49", False, 4),
        (1, "gbrp", 8, 0, 0, "64x48", False, 3),
        (3, "yuv422p10le", 10, 1, 0, "98x70", True, 4),
        (3, "yuv422p10le", 10, 1, 0, "98x70", False, 6),
        (3, "yuv440p10le", 10, 0, 1, "64x48", False, 4),
        (3, "yuv444p10le", 10, 0, 0, "98x70", True, 4),
        (3, "yuv444p10le", 10, 0, 0, "98x70", False, 6),
        (3, "yuv422p12le", 12, 1, 0, "98x70", False, 6),
        (3, "yuv444p12le", 12, 0, 0, "98x70", False, 6),
        (3, "gbrp10le", 10, 0, 0, "64x48", False, 3),
        (3, "gbrp12le", 12, 0, 0, "64x48", False, 3),
    ]
    for profile, pix_fmt, depth, sx, sy, size, lossless, frames in cases:
        w, h = map(int, size.split("x"))
        ivf_path = root / f"p{profile}_{pix_fmt}_{size}_{int(lossless)}.ivf"
        opts = ["-lossless", "1", "-crf", "0", "-b:v", "0"] if lossless else ["-crf", "26", "-b:v", "0"]
        data, packets = encode_ivf(ivf_path, size, profile, pix_fmt, frames, opts)
        want = ref_raw(ivf_path, pix_fmt)
        frame_bytes = expected_frame_bytes(w, h, sx, sy, depth)
        assert len(want) == frames * frame_bytes, (pix_fmt, len(want), frames * frame_bytes)
        suffix = "" if depth == 8 else f"-{depth}"

        # Keyframe
        r = run_cli(cli, root, packets[0], f"vp9-key{suffix}")
        assert r.returncode == 0, (profile, pix_fmt, size, lossless, "key", r.stderr)
        got = (root / "out.raw").read_bytes()
        assert got == want[:frame_bytes], (profile, pix_fmt, size, lossless, "key", first_diff(got, want[:frame_bytes]))

        # IVF multi-frame
        r = run_cli(cli, root, data, f"vp9-ivf{suffix}")
        assert r.returncode == 0, (profile, pix_fmt, size, lossless, "ivf", r.stderr)
        got = (root / "out.raw").read_bytes()
        assert got == want, (profile, pix_fmt, size, lossless, "ivf", first_diff(got, want))

        # WebM remux
        webm_path = ivf_path.with_suffix(".webm")
        subprocess.run(["ffmpeg", "-loglevel", "error", "-i", str(ivf_path), "-c", "copy", "-y", str(webm_path)], check=True)
        r = run_cli(cli, root, webm_path.read_bytes(), f"webm-vp9{suffix}")
        assert r.returncode == 0, (profile, pix_fmt, size, lossless, "webm", r.stderr)
        got = (root / "out.raw").read_bytes()
        assert got == want, (profile, pix_fmt, size, lossless, "webm", first_diff(got, want))

        # show_existing_frame (tests 1-byte profile 1 and 2-byte profile 3 with reserved_zero!)
        if size == "134x94" or size == "98x70":
            rep_pkt = show_existing_packet(profile, 0)
            rep_ivf = root / "rep.ivf"
            rep_ivf.write_bytes(build_ivf(w, h, packets + [rep_pkt]))
            rep_want = ref_raw(rep_ivf, pix_fmt)
            r = run_cli(cli, root, rep_ivf.read_bytes(), f"vp9-ivf{suffix}")
            assert r.returncode == 0, (profile, pix_fmt, "show_existing", r.stderr)
            got = (root / "out.raw").read_bytes()
            assert got == rep_want, (profile, pix_fmt, "show_existing", first_diff(got, rep_want))

        # Wrong depth must fail
        wrong_suffix = "-10" if depth != 10 else "-12"
        assert run_cli(cli, root, packets[0], f"vp9-key{wrong_suffix}").returncode == 1
        # Truncated must fail
        assert run_cli(cli, root, data[:-3], f"vp9-ivf{suffix}").returncode == 1
        print(f"OK p={profile} {pix_fmt} {size} lossless={int(lossless)} frames={frames}")


def test_render_size(cli, root):
    # Test render_and_frame_size_different = 1 on Profile 0, 1 (4:2:2), 2 (10-bit), 3 (4:4:4 12-bit).
    specs = [
        (0, "yuv420p", 8, 68, "vp9-key"),
        (1, "yuv422p", 8, 71, "vp9-key"),
        (2, "yuv420p10le", 10, 69, "vp9-key-10"),
        (3, "yuv444p12le", 12, 73, "vp9-key-12"),
    ]
    for profile, pix_fmt, depth, flag_bit, cmd in specs:
        ivf_path = root / f"rs_{profile}.ivf"
        _, packets = encode_ivf(ivf_path, "128x96", profile, pix_fmt, 1, ["-crf", "24", "-b:v", "0"])
        patched = patch_render_size(packets[0], profile, 160, 120, flag_bit)
        rs_ivf = root / f"rs_{profile}_patched.ivf"
        rs_ivf.write_bytes(build_ivf(128, 96, [patched]))
        want = ref_raw(rs_ivf, pix_fmt)
        r = run_cli(cli, root, patched, cmd)
        assert r.returncode == 0, (profile, pix_fmt, r.stderr)
        got = (root / "out.raw").read_bytes()
        assert got == want, (profile, pix_fmt, first_diff(got, want))
        print(f"OK render_size p={profile} {pix_fmt} 128x96->render 160x120")


def test_scaled_inter(cli, root):
    # Build real VP9 streams where inter frames explicitly differ in coded size from their reference slot.
    # Also test a round-trip hidden scaled inter frame (128x96 -> hidden 64x48 -> visible 128x96)
    # so ffmpeg outputs raw 128x96 with zero swscale resampling!
    src_64 = root / "src64.ivf"
    _, pkts_64 = encode_ivf(src_64, "64x48", 0, "yuv420p", 2, ["-error-resilient", "1", "-crf", "24", "-b:v", "0"])
    end_hdr_64 = trace_header_end_bits(src_64, 1)
    old_off_64 = (end_hdr_64 + 7) // 8
    bits_64 = "".join(f"{b:08b}" for b in pkts_64[1])

    def make_explicit_inter(w, h, shown=True, refresh=0x01):
        # VP9 §6.2 order: show_frame (bit 6), error_resilient_mode (bit 7), optional intra_only=0 when show_frame==0.
        prefix = bits_64[:6] + ("1" if shown else "0") + bits_64[7:8] + ("" if shown else "0") + f"{refresh:08b}" + bits_64[16:28]
        nh = prefix + "000" + f"{w - 1:016b}" + f"{h - 1:016b}" + bits_64[29:end_hdr_64]
        nh += "0" * (-len(nh) % 8)
        return int(nh, 2).to_bytes(len(nh) // 8, "big") + pkts_64[1][old_off_64:]

    p_64_vis = make_explicit_inter(64, 48, shown=True, refresh=0x01)
    p_64_hid = make_explicit_inter(64, 48, shown=False, refresh=0x01)

    src_128 = root / "src128.ivf"
    _, pkts_128 = encode_ivf(src_128, "128x96", 0, "yuv420p", 2, ["-error-resilient", "1", "-crf", "24", "-b:v", "0"])
    end_hdr_128 = trace_header_end_bits(src_128, 1)
    old_off_128 = (end_hdr_128 + 7) // 8
    bits_128 = "".join(f"{b:08b}" for b in pkts_128[1])
    nh128 = bits_128[:28] + "000" + f"{127:016b}" + f"{95:016b}" + bits_128[29:end_hdr_128]
    nh128 += "0" * (-len(nh128) % 8)
    p_128_vis = int(nh128, 2).to_bytes(len(nh128) // 8, "big") + pkts_128[1][old_off_128:]

    # 1. Exact round-trip: key 128x96 -> hidden 64x48 (2x downscale ref) -> vis 128x96 (2x upscale ref)
    rt_ivf = root / "scaled_rt.ivf"
    rt_ivf.write_bytes(build_ivf(128, 96, [pkts_128[0], p_64_hid, p_128_vis]))
    want = ref_raw(rt_ivf, "yuv420p")
    r = run_cli(cli, root, rt_ivf.read_bytes(), "vp9-ivf")
    assert r.returncode == 0, ("scaled_rt", r.stderr)
    got = (root / "out.raw").read_bytes()
    assert got == want, ("scaled_rt", first_diff(got, want))
    print("OK scaled_rt 128x96 -> hidden 64x48 -> vis 128x96 exact")

    # 2. Non-exact / fractional scaling ratios (96x72 -> hidden 64x48 -> vis 96x72, 100x76 -> hidden 64x48 -> vis 100x76)
    for ref_size in ["96x72", "100x76", "32x24"]:
        rw, rh = map(int, ref_size.split("x"))
        fk = root / f"sk_{ref_size}.ivf"
        _, pk = encode_ivf(fk, ref_size, 0, "yuv420p", 2, ["-error-resilient", "1", "-crf", "24", "-b:v", "0"])
        eh = trace_header_end_bits(fk, 1)
        oo = (eh + 7) // 8
        bb = "".join(f"{b:08b}" for b in pk[1])
        nb = bb[:28] + "000" + f"{rw - 1:016b}" + f"{rh - 1:016b}" + bb[29:eh]
        nb += "0" * (-len(nb) % 8)
        p_back = int(nb, 2).to_bytes(len(nb) // 8, "big") + pk[1][oo:]
        test_ivf = root / f"rt_{ref_size}.ivf"
        test_ivf.write_bytes(build_ivf(rw, rh, [pk[0], p_64_hid, p_back]))
        want = ref_raw(test_ivf, "yuv420p")
        r = run_cli(cli, root, test_ivf.read_bytes(), "vp9-ivf")
        assert r.returncode == 0, (ref_size, r.stderr)
        got = (root / "out.raw").read_bytes()
        assert got == want, (ref_size, first_diff(got, want))
        print(f"OK scaled_rt {ref_size} -> hidden 64x48 -> vis {ref_size} exact")

    # 3. Direct visible scaled output (128x96 -> vis 64x48 resampled to 128x96) + show_existing_frame from scaled slot!
    vis_ivf = root / "scaled_vis.ivf"
    vis_ivf.write_bytes(build_ivf(128, 96, [pkts_128[0], p_64_vis, show_existing_packet(0, 0)]))
    r = run_cli(cli, root, vis_ivf.read_bytes(), "vp9-ivf")
    assert r.returncode == 0, ("scaled_vis", r.stderr)
    got = (root / "out.raw").read_bytes()
    assert len(got) == 3 * 128 * 96 * 3 // 2
    assert got[128 * 96 * 3 // 2:2 * 128 * 96 * 3 // 2] == got[2 * 128 * 96 * 3 // 2:]
    print("OK scaled_vis + show_existing_frame from scaled slot")

    # 4. Invalid scale ratios must be rejected (>2x upscale and >16x downscale)
    for bad_size in ["16x16", "1088x64"]:
        bw, bh = map(int, bad_size.split("x"))
        fk = root / f"bad_{bad_size}.ivf"
        _, pk = encode_ivf(fk, bad_size, 0, "yuv420p", 1, ["-crf", "24", "-b:v", "0"])
        bad_ivf = root / f"bad_scale_{bad_size}.ivf"
        bad_ivf.write_bytes(build_ivf(bw, bh, [pk[0], p_64_vis]))
        r = run_cli(cli, root, bad_ivf.read_bytes(), "vp9-ivf")
        assert r.returncode == 1, (bad_size, "should reject invalid scale ratio", r.returncode, r.stderr)
        print(f"OK rejected invalid scale {bad_size} -> 64x48")

    # 5. Profile 1 (4:2:2, 4:4:0, 4:4:4) & Profile 3 (4:2:2/4:4:4 10-bit) scaled round-trips (incl. odd chroma 100x76)
    for prof, pf, size, cmd in [
        (1, "yuv422p", "96x72", "vp9-ivf"),
        (1, "yuv440p", "96x72", "vp9-ivf"),
        (1, "yuv444p", "96x72", "vp9-ivf"),
        (3, "yuv422p10le", "100x76", "vp9-ivf-10"),
        (3, "yuv444p10le", "96x72", "vp9-ivf-10"),
    ]:
        rw, rh = map(int, size.split("x"))
        res_bits = 1 if prof == 3 else 0
        f64 = root / f"sp_{prof}_{pf}_64.ivf"
        _, p64 = encode_ivf(f64, "64x48", prof, pf, 2, ["-error-resilient", "1", "-crf", "24", "-b:v", "0", "-cpu-used", "8"])
        eh64 = trace_header_end_bits(f64, 1)
        oo64 = (eh64 + 7) // 8
        b64 = "".join(f"{b:08b}" for b in p64[1])
        pref = b64[:6 + res_bits] + "0" + b64[7 + res_bits:8 + res_bits] + "000000001" + b64[16 + res_bits:28 + res_bits]
        nh64 = pref + "000" + f"{63:016b}" + f"{47:016b}" + b64[29 + res_bits:eh64]
        nh64 += "0" * (-len(nh64) % 8)
        p_h = int(nh64, 2).to_bytes(len(nh64) // 8, "big") + p64[1][oo64:]

        fw = root / f"sp_{prof}_{pf}_{size}.ivf"
        _, pw = encode_ivf(fw, size, prof, pf, 2, ["-error-resilient", "1", "-crf", "24", "-b:v", "0", "-cpu-used", "8"])
        ehw = trace_header_end_bits(fw, 1)
        oow = (ehw + 7) // 8
        bw = "".join(f"{b:08b}" for b in pw[1])
        nhw = bw[:28 + res_bits] + "000" + f"{rw - 1:016b}" + f"{rh - 1:016b}" + bw[29 + res_bits:ehw]
        nhw += "0" * (-len(nhw) % 8)
        p_b = int(nhw, 2).to_bytes(len(nhw) // 8, "big") + pw[1][oow:]

        ivfp = root / f"rt_p{prof}_{pf}_{size}.ivf"
        ivfp.write_bytes(build_ivf(rw, rh, [pw[0], p_h, p_b]))
        wantp = ref_raw(ivfp, pf)
        rp = run_cli(cli, root, ivfp.read_bytes(), cmd)
        assert rp.returncode == 0, (prof, pf, size, rp.stderr)
        gotp = (root / "out.raw").read_bytes()
        assert gotp == wantp, (prof, pf, size, first_diff(gotp, wantp))
        print(f"OK scaled_rt p={prof} {pf} {size} -> hidden 64x48 -> vis {size} exact")


def test_p1_422_scroll_and_limits(cli, root):
    # Regression guard for VP9 v0.7 §8.5.1 4:2:2 split-MV averaging (hscroll/vscroll/dscroll)
    for name, expr in [
        ("hscroll", "testsrc2=size=128x96:rate=12,crop=96:72:n*2:0"),
        ("vscroll", "testsrc2=size=128x96:rate=12,crop=96:72:0:n*2"),
        ("dscroll", "testsrc2=size=128x96:rate=12,crop=96:72:n*2:n"),
    ]:
        p = root / f"p1_{name}.ivf"
        subprocess.run([
            "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", expr,
            "-frames:v", "6", "-c:v", "libvpx-vp9", "-profile:v", "1",
            "-pix_fmt", "yuv422p", "-threads", "1", "-lag-in-frames", "0",
            "-crf", "24", "-b:v", "0", "-cpu-used", "8", "-f", "ivf", "-y", str(p),
        ], check=True)
        want = ref_raw(p, "yuv422p")
        r = run_cli(cli, root, p.read_bytes(), "vp9-ivf")
        assert r.returncode == 0, (name, r.stderr)
        got = (root / "out.raw").read_bytes()
        assert got == want, (name, first_diff(got, want))
        print(f"OK p=1 yuv422p {name} exact")

    # Keyframe subsampling switch (4:2:2 -> 4:4:4) and oversized render_size must fail
    _, pk422 = encode_ivf(root / "sw422.ivf", "64x48", 1, "yuv422p", 1)
    _, pk444 = encode_ivf(root / "sw444.ivf", "64x48", 1, "yuv444p", 1)
    assert run_cli(cli, root, build_ivf(64, 48, [pk422[0], pk444[0]]), "vp9-ivf").returncode == 1
    _, pk0 = encode_ivf(root / "rs_huge.ivf", "64x48", 0, "yuv420p", 1)
    assert run_cli(cli, root, patch_render_size(pk0[0], 0, 65536, 65536, 68), "vp9-key").returncode == 1
    print("OK subsampling-switch and oversized render_size rejected")


def test_negative_headers(cli, root):
    # Profile 1/3 with forbidden 4:2:0 subsampling (sub_x=1, sub_y=1) must fail!
    for profile, pix_fmt, depth, sx_bit, cmd in [
        (1, "yuv422p", 8, 36, "vp9-key"),
        (3, "yuv422p10le", 10, 38, "vp9-key-10"),
    ]:
        p = root / f"neg_p{profile}.ivf"
        _, pkts = encode_ivf(p, "32x24", profile, pix_fmt, 1)
        bits = list("".join(f"{b:08b}" for b in pkts[0]))
        # Confirm encoded bits are 1, 0 (4:2:2)
        assert bits[sx_bit] == "1" and bits[sx_bit + 1] == "0", (profile, "".join(bits[sx_bit - 2:sx_bit + 4]))
        # Flip sub_y to 1 -> forbidden 4:2:0 in Profile 1/3
        bits[sx_bit + 1] = "1"
        bad = int("".join(bits), 2).to_bytes(len(bits) // 8, "big")
        assert run_cli(cli, root, bad, cmd).returncode == 1, (profile, "accepted 4:2:0")
        # Flip reserved_zero in color_config to 1
        bits[sx_bit + 1] = "0"
        bits[sx_bit + 2] = "1"
        bad_res = int("".join(bits), 2).to_bytes(len(bits) // 8, "big")
        assert run_cli(cli, root, bad_res, cmd).returncode == 1, (profile, "accepted color_config reserved=1")
    # Profile 3 header reserved_zero (bit 4) = 1 must fail!
    p3 = root / "neg_p3_res.ivf"
    _, pkts3 = encode_ivf(p3, "32x24", 3, "yuv422p10le", 1)
    bad_p3 = bytes([pkts3[0][0] | 0x08]) + pkts3[0][1:]
    assert run_cli(cli, root, bad_p3, "vp9-key-10").returncode == 1
    # Profile 3 1-byte show_existing_frame must fail!
    rep_bad = build_ivf(32, 24, [pkts3[0], bytes([0xB8])])
    assert run_cli(cli, root, rep_bad, "vp9-ivf-10").returncode == 1
    # Profile 0 with CS_RGB (color_space=7) must fail!
    p0 = root / "neg_p0.ivf"
    _, pkts0 = encode_ivf(p0, "32x24", 0, "yuv420p", 1)
    bad_rgb = bytearray(pkts0[0])
    bad_rgb[4] |= 0xE0
    assert run_cli(cli, root, bytes(bad_rgb), "vp9-key").returncode == 1
    # Profile mismatch on show_existing_frame (p1 key followed by p0 show_existing) must fail!
    p1 = root / "neg_p1_mix.ivf"
    _, pkts1 = encode_ivf(p1, "32x24", 1, "yuv422p", 1)
    mix_ivf = build_ivf(32, 24, [pkts1[0], bytes([0x88])])
    assert run_cli(cli, root, mix_ivf, "vp9-ivf").returncode == 1
    # Profile 0 key followed by profile 1 show_existing must fail!
    mix_ivf2 = build_ivf(32, 24, [pkts0[0], bytes([0xA8])])
    assert run_cli(cli, root, mix_ivf2, "vp9-ivf").returncode == 1
    # Truncated and empty payloads
    assert run_cli(cli, root, b"", "vp9-key").returncode == 1
    assert run_cli(cli, root, pkts0[0][:4], "vp9-key").returncode == 1
    print("OK negative headers")


def test_all(cli, root):
    test_profiles_1_and_3(cli, root)
    test_render_size(cli, root)
    test_scaled_inter(cli, root)
    test_p1_422_scroll_and_limits(cli, root)
    test_negative_headers(cli, root)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test_all(Path(sys.argv[1]).resolve(), Path(tmp))
