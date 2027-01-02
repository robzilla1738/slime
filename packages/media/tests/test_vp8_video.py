"""Byte-exact decoded planes from synthetic VP8 video, compared with FFmpeg."""
import os
import struct
import subprocess
import sys
import tempfile
from pathlib import Path


def ffmpeg(*args):
    return subprocess.check_output(["ffmpeg", "-loglevel", "error", *args])


def decode(cli, cmd, src, dest, check=True):
    return subprocess.run([cli, cmd, src.name, dest.name], check=check, cwd=src.parent,
                          env={**os.environ, "SLIME_GRANT_FS_ROOT": str(src.parent)},
                          capture_output=True)


def check(cli, root, name, source, frames, *opts):
    path = root / f"{name}.ivf"
    out = path.with_suffix(".yuv")
    ffmpeg("-f", "lavfi", "-i", source, "-frames:v", str(frames),
           "-pix_fmt", "yuv420p", "-c:v", "libvpx", "-threads", "1", *opts, str(path))
    ivf = path.read_bytes()
    size = struct.unpack_from("<I", ivf, 32)[0]
    first = ivf[44:44+size]
    assert not first[0] & 1
    if frames > 1:
        assert ivf[56+size] & 1, "expected an inter frame"
    if name == "solid":
        # Existing WebP keyframe decoder is the control.
        payload = b"WEBPVP8 " + struct.pack("<I", size) + first + bytes(size % 2)
        webp = root / "key.webp"
        webp.write_bytes(b"RIFF" + struct.pack("<I", len(payload)) + payload)
        decode(cli, "webp-decode", webp, root / "key.rgba")
        print("WebP control passed")
    reference = ffmpeg("-c:v", "vp8", "-i", str(path), "-pix_fmt", "yuv420p",
                       "-f", "rawvideo", "-")
    decode(cli, "vp8-ivf", path, out)
    actual = out.read_bytes()
    assert len(actual) == len(reference), (name, len(actual), len(reference))
    if actual != reference:
        first = next(i for i, pair in enumerate(zip(actual, reference)) if pair[0] != pair[1])
        raise AssertionError((name, "first differing byte", first, actual[first], reference[first]))
    print(name, "exact", len(actual), "bytes")
    return ivf, size


def check_altref(cli, root):
    # Two-pass encoding inserts hidden alt-reference packets. The muxer
    # includes them in its count, but they must never become output frames.
    path = root / "alt.ivf"
    for phase in ("1", "2"):
        ffmpeg("-f", "lavfi", "-i", "testsrc2=size=160x128:rate=20", "-frames:v", "60",
               "-threads", "1", "-c:v", "libvpx", "-b:v", "180k", "-pass", phase,
               "-passlogfile", str(root / "pass"), "-lag-in-frames", "18", "-auto-alt-ref", "1",
               "-f", "ivf", str(path if phase == "2" else root / "first.ivf"))
    data = path.read_bytes()
    pos = 32
    hidden = 0
    while pos < len(data):
        if not data[pos+12] & 16:
            hidden += 1
        pos += 12 + struct.unpack_from("<I", data, pos)[0]
    assert hidden > 0
    reference = ffmpeg("-c:v", "vp8", "-i", str(path), "-fps_mode", "passthrough",
                       "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    decode(cli, "vp8-ivf", path, root / "alt.yuv")
    assert len(reference) == 60 * 160 * 128 * 3 // 2
    assert (root / "alt.yuv").read_bytes() == reference
    print("altref exact", hidden, "hidden packets")


def main(cli, root):
    ivf, size = check(cli, root, "solid", "color=blue:size=32x32", 5)
    check(cli, root, "crop", "testsrc2=size=70x50", 10, "-g", "5")
    check(cli, root, "motion", "testsrc2=size=160x112:rate=10", 20, "-b:v", "150k")
    check(cli, root, "realtime", "testsrc2=size=128x96", 15,
          "-deadline", "realtime", "-cpu-used", "8")
    bad = root / "bad.ivf"
    for name, data in {
        "truncated": ivf[:-1],
        "wrong dimensions": ivf[:12] + b"\xff\xff" + ivf[14:],
        "no reference": ivf[:24] + struct.pack("<I", 4) + ivf[28:32] + ivf[44+size:],
        "wrong codec": ivf[:8] + b"VP90" + ivf[12:],
        "size": ivf[:32] + b"\xff" * 4 + ivf[36:],
        "missing frame": ivf[:44+size],
        "short partition": (ivf[:24] + struct.pack("<I", 1) + ivf[28:32]
                            + struct.pack("<I", size-4) + ivf[36:40+size]),
    }.items():
        bad.write_bytes(data)
        result = decode(cli, "vp8-ivf", bad, root / "bad.yuv", check=False)
        assert result.returncode == 1 and b"ERR " in result.stderr, (name, result)
    print("invalid inputs rejected")

    # The VP8 track is second, with audio blocks interspersed across clusters.
    webm = root / "motion.webm"
    ffmpeg("-f", "lavfi", "-i", "anullsrc=r=48000:cl=mono", "-i", str(root / "motion.ivf"),
           "-map", "0:a", "-map", "1:v", "-c:a", "libopus", "-c:v", "copy", "-shortest",
           "-cluster_time_limit", "150", str(webm))
    assert webm.read_bytes().count(b"\x1f\x43\xb6\x75") > 2
    decode(cli, "webm-vp8", webm, root / "webm.yuv")
    assert (root / "webm.yuv").read_bytes() == (root / "motion.yuv").read_bytes()
    for label, data in {
        "truncated segment": webm.read_bytes()[:-1],
        "wrong codec": webm.read_bytes().replace(b"V_VP8", b"V_VP9"),
    }.items():
        bad.write_bytes(data)
        result = decode(cli, "webm-vp8", bad, root / "bad.yuv", check=False)
        assert result.returncode == 1 and b"ERR " in result.stderr, (label, result)
    print("WebM exact, invalid tracks and truncation rejected")
    check_altref(cli, root)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tempdir:
        main(Path(sys.argv[1]).resolve(), Path(tempdir))
